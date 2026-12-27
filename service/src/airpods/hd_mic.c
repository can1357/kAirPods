/*
 * SPDX-License-Identifier: GPL-3.0-or-later
 * SPDX-FileCopyrightText: 2024 EarPort Contributors
 */

/* PipeWire's headers use POSIX 2008 (locale_t) */
#define _GNU_SOURCE

/*
 * Adapted from Anoryth/earport daemon/src/hd_mic.c, d77e0d30c9deeca5.
 * PipeWire owns the loop here. Bluetooth, retries and the lifetime of the
 * source belong to kairpodsd. No GLib main loop or second AAP connection.
 */
#include <errno.h>
#include <sys/socket.h>
#include <libavcodec/avcodec.h>
#include <math.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>
#include <spa/utils/string.h>
#include <stdlib.h>
#include <string.h>

#define RATE 64000
#define STOP_DELAY 2
#define AUDIO_TIMEOUT 3
/* AudioSpecificConfig: AAC-ELD (object type 39), 48 kHz index, mono, 480
 * samples a frame. The decoder's rate doesn't matter: the AirPods send a
 * frame every 7.5 ms, so the samples are 64 kHz. */
static const uint8_t ELD_ASC[] = { 0xF8, 0xE6, 0x30, 0x00 };
/* The raw stream is quiet (soft speech around -45 dBFS): automatic gain up
 * to +24 dB, aiming the peaks at -6 dBFS. Lowered at once on a frame that
 * would clip (measured before amplifying it), raised back over ~2 s. */
#define MAX_GAIN 16.0f
#define TARGET_PEAK 0.5f
#define GAIN_RELEASE 1.0105f   /* A frame (7.5 ms) each: x16 in 2 s */
/* The packets come in bursts (4 frames every 30 ms): keep some ahead */
#define RING_SIZE (RATE / 2)
#define PRIME_SAMPLES (RATE * 40 / 1000)
#define MAX_LATENCY_SAMPLES (RATE * 200 / 1000)

typedef struct {
    int fd;
    AVCodecContext *codec;
    AVPacket *packet;
    AVFrame *frame;
    struct pw_main_loop *main;
    struct pw_loop *loop;
    struct pw_stream *stream;
    struct pw_registry *registry;
    struct spa_source *timer;
    unsigned active_links;
    bool recording, capturing, retried;

    float ring[RING_SIZE];
    size_t ring_read, ring_fill;
    bool primed;
    float gain;
} HdMic;

static bool open_decoder(HdMic *mic)
{
    const AVCodec *aac = avcodec_find_decoder(AV_CODEC_ID_AAC);
    mic->codec = aac != NULL ? avcodec_alloc_context3(aac) : NULL;
    mic->packet = av_packet_alloc();
    mic->frame = av_frame_alloc();
    if (mic->codec == NULL || mic->packet == NULL || mic->frame == NULL)
        return false;

    mic->codec->extradata = av_mallocz(sizeof(ELD_ASC) + AV_INPUT_BUFFER_PADDING_SIZE);
    if (mic->codec->extradata == NULL)
        return false;
    memcpy(mic->codec->extradata, ELD_ASC, sizeof(ELD_ASC));
    mic->codec->extradata_size = sizeof(ELD_ASC);
    mic->codec->sample_rate = 48000;
    av_channel_layout_default(&mic->codec->ch_layout, 1);
    return avcodec_open2(mic->codec, aac, NULL) == 0 &&
           mic->codec->sample_fmt == AV_SAMPLE_FMT_FLTP;
}

static float hd_mic_next_gain(float gain, float peak)
{
    float wanted = peak > TARGET_PEAK / MAX_GAIN ? TARGET_PEAK / peak : MAX_GAIN;
    if (wanted < 1.0f)
        wanted = 1.0f;
    return wanted < gain ? wanted : SPA_MIN(wanted, gain * GAIN_RELEASE);
}

static void ring_push(HdMic *mic, const float *samples, size_t n)
{
    float peak = 0;
    for (size_t i = 0; i < n; i++)
        peak = SPA_MAX(peak, fabsf(samples[i]));
    mic->gain = hd_mic_next_gain(mic->gain, peak);

    for (size_t i = 0; i < n; i++) {
        if (mic->ring_fill == RING_SIZE) {
            mic->ring_read = (mic->ring_read + 1) % RING_SIZE;
            mic->ring_fill--;
        }
        float s = samples[i] * mic->gain;
        mic->ring[(mic->ring_read + mic->ring_fill) % RING_SIZE] = s > 1 ? 1 : s < -1 ? -1 : s;
        mic->ring_fill++;
    }
    /* The AirPods' clock runs a little ahead of PipeWire's: drop the excess */
    if (mic->ring_fill > MAX_LATENCY_SAMPLES) {
        size_t drop = mic->ring_fill - PRIME_SAMPLES;
        mic->ring_read = (mic->ring_read + drop) % RING_SIZE;
        mic->ring_fill -= drop;
    }
}

/* A single timer guards the decoder while streaming and delays STOP while idle. */
static void arm_timer(HdMic *mic, int seconds)
{
    struct timespec delay = { .tv_sec = seconds };
    if (pw_loop_update_timer(mic->loop, mic->timer, &delay, NULL, false) < 0)
        pw_main_loop_quit(mic->main);
}

/* One SEQPACKET record per AAC-ELD access unit. All callbacks, including
 * process, run on the same loop (no PW_STREAM_FLAG_RT_PROCESS). */
static void on_audio(void *data, int fd, uint32_t mask)
{
    HdMic *mic = data;
    uint8_t buf[UINT8_MAX + AV_INPUT_BUFFER_PADDING_SIZE];
    ssize_t len = recv(fd, buf, UINT8_MAX, MSG_TRUNC);
    if (len < 0 && (errno == EAGAIN || errno == EINTR) && !(mask & (SPA_IO_HUP | SPA_IO_ERR)))
        return;
    if (len <= 0 || len > UINT8_MAX) {
        pw_main_loop_quit(mic->main);
        return;
    }
    if (!mic->recording)
        return;

    memset(buf + len, 0, AV_INPUT_BUFFER_PADDING_SIZE);
    mic->packet->data = buf;
    mic->packet->size = (int)len;
    if (avcodec_send_packet(mic->codec, mic->packet) < 0)
        return;
    while (avcodec_receive_frame(mic->codec, mic->frame) == 0) {
        if (mic->frame->format == AV_SAMPLE_FMT_FLTP && mic->frame->ch_layout.nb_channels == 1) {
            mic->retried = false;
            arm_timer(mic, AUDIO_TIMEOUT);
            ring_push(mic, (const float *)mic->frame->data[0], (size_t)mic->frame->nb_samples);
        }
    }
}

static void on_process(void *data)
{
    HdMic *mic = data;
    struct pw_buffer *b = pw_stream_dequeue_buffer(mic->stream);
    if (b == NULL)
        return;
    struct spa_data *d = &b->buffer->datas[0];
    float *dst = d->data;
    if (dst == NULL) {
        d->chunk->size = 0;
        pw_stream_queue_buffer(mic->stream, b);
        return;
    }

    size_t n = d->maxsize / sizeof(float);
    if (b->requested > 0 && b->requested < n)
        n = (size_t)b->requested;
    if (!mic->primed && mic->ring_fill >= PRIME_SAMPLES)
        mic->primed = true;
    size_t got = mic->primed ? SPA_MIN(n, mic->ring_fill) : 0;
    for (size_t i = 0; i < got; i++)
        dst[i] = mic->ring[(mic->ring_read + i) % RING_SIZE];
    mic->ring_read = (mic->ring_read + got) % RING_SIZE;
    mic->ring_fill -= got;
    if (got < n) {
        /* Ran dry: silence, and wait to have some ahead again */
        memset(dst + got, 0, (n - got) * sizeof(float));
        mic->primed = false;
    }

    d->chunk->offset = 0;
    d->chunk->stride = sizeof(float);
    d->chunk->size = (uint32_t)(n * sizeof(float));
    b->size = n;
    pw_stream_queue_buffer(mic->stream, b);
}

static void demand(HdMic *mic, bool active)
{
    uint8_t value = active;
    if (mic->capturing == active)
        return;
    mic->capturing = active;
    if (send(mic->fd, &value, 1, MSG_NOSIGNAL) != 1)
        pw_main_loop_quit(mic->main);
}

static void reset_audio(HdMic *mic)
{
    mic->ring_fill = 0;
    mic->primed = false;
    mic->gain = MAX_GAIN;
    avcodec_flush_buffers(mic->codec);
}

static void on_timeout(void *data, uint64_t expirations)
{
    (void)expirations;
    HdMic *mic = data;
    demand(mic, false);
    if (!mic->recording)
        return;

    /* A successful START write does not mean the earbuds are sending audio. */
    if (mic->retried) {
        /* Distinguish a failed uplink from a restartable PipeWire disconnect. */
        const uint8_t unavailable = 2;
        send(mic->fd, &unavailable, 1, MSG_NOSIGNAL);
        pw_main_loop_quit(mic->main);
        return;
    }
    pw_log_warn("No decoded HD microphone audio, restarting capture");
    mic->retried = true;
    reset_audio(mic);
    demand(mic, true);
    arm_timer(mic, AUDIO_TIMEOUT);
}

static void on_error(void *data, uint32_t id, int seq, int res, const char *message)
{
    (void)seq;
    (void)message;
    HdMic *mic = data;
    if (id == PW_ID_CORE || res == -EPIPE)
        pw_main_loop_quit(mic->main);
}

/* A running Bluetooth sink can drive an unlinked source. Only active links
 * to a streaming source count as recorders. All events run on this loop. */
static void update_recording(HdMic *mic)
{
    bool active = mic->active_links > 0 &&
                  pw_stream_get_state(mic->stream, NULL) == PW_STREAM_STATE_STREAMING;
    if (active == mic->recording)
        return;
    mic->recording = active;
    if (active) {
        mic->retried = false;
        mic->gain = MAX_GAIN;
        demand(mic, true);
        arm_timer(mic, AUDIO_TIMEOUT);
    } else {
        /* Only the radio command gets a grace period. Discard audio immediately. */
        pw_stream_flush(mic->stream, false);
        reset_audio(mic);
        arm_timer(mic, STOP_DELAY);
    }
}

static void on_state(void *data, enum pw_stream_state old,
                     enum pw_stream_state state, const char *error)
{
    (void)old;
    (void)error;
    HdMic *mic = data;
    if (state == PW_STREAM_STATE_ERROR || state == PW_STREAM_STATE_UNCONNECTED)
        pw_main_loop_quit(mic->main);
    else
        update_recording(mic);
}

typedef struct {
    HdMic *mic;
    struct pw_proxy *proxy;
    struct spa_hook listener, proxy_listener;
    bool active;
} Recorder;

static void set_active(Recorder *rec, bool active)
{
    if (rec->active == active)
        return;
    rec->active = active;
    if (active)
        rec->mic->active_links++;
    else
        rec->mic->active_links--;
    if (rec->mic->stream)
        update_recording(rec->mic);
}

static void link_info(void *data, const struct pw_link_info *info)
{
    set_active(data, info->state == PW_LINK_STATE_ACTIVE);
}

static void link_removed(void *data)
{
    Recorder *rec = data;
    set_active(rec, false);
    pw_proxy_destroy(rec->proxy);
}

static void on_global(void *data, uint32_t id, uint32_t permissions, const char *type,
                      uint32_t version, const struct spa_dict *props)
{
    (void)permissions;
    HdMic *mic = data;
    if (!props || strcmp(type, PW_TYPE_INTERFACE_Link) != 0)
        return;
    const char *output = spa_dict_lookup(props, PW_KEY_LINK_OUTPUT_NODE);
    uint32_t node;
    if (!output || !spa_atou32(output, &node, 10) || node != pw_stream_get_node_id(mic->stream))
        return;

    static const struct pw_proxy_events proxy_events = {
        PW_VERSION_PROXY_EVENTS, .removed = link_removed,
    };
    static const struct pw_link_events link_events = {
        PW_VERSION_LINK_EVENTS, .info = link_info,
    };
    struct pw_link *link = pw_registry_bind(mic->registry, id, type,
                                            SPA_MIN(version, (uint32_t)PW_VERSION_LINK), sizeof(Recorder));
    if (!link)
        return;
    struct pw_proxy *proxy = (struct pw_proxy *)link;
    Recorder *rec = pw_proxy_get_user_data(proxy);
    *rec = (Recorder){ .mic = mic, .proxy = proxy };
    pw_proxy_add_listener(proxy, &rec->proxy_listener, &proxy_events, rec);
    pw_link_add_listener(link, &rec->listener, &link_events, rec);
}

static const struct pw_registry_events registry_events = {
    PW_VERSION_REGISTRY_EVENTS, .global = on_global,
};
static const struct pw_core_events core_events = {
    PW_VERSION_CORE_EVENTS, .error = on_error,
};
static const struct pw_stream_events stream_events = {
    PW_VERSION_STREAM_EVENTS, .process = on_process, .state_changed = on_state,
};

static int run_source(HdMic *mic, struct pw_core *core, const char *node, const char *description)
{
    struct spa_hook core_listener, stream_listener, registry_listener;
    pw_core_add_listener(core, &core_listener, &core_events, mic);
    mic->stream = pw_stream_new(core, "kAirPods HD microphone",
        pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio",
                          PW_KEY_MEDIA_CLASS, "Audio/Source",
                          PW_KEY_NODE_NAME, node,
                          PW_KEY_NODE_DESCRIPTION, description,
                          PW_KEY_MEDIA_ICON_NAME, "audio-headset",
                          PW_KEY_NODE_PAUSE_ON_IDLE, "true",
                          PW_KEY_PRIORITY_SESSION, "1",
                          NULL));
    int result = -ENOMEM;
    if (!mic->stream)
        goto done;
    pw_stream_add_listener(mic->stream, &stream_listener, &stream_events, mic);

    uint8_t pod[512];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(pod, sizeof(pod));
    struct spa_audio_info_raw info = {
        .format = SPA_AUDIO_FORMAT_F32,
        .rate = RATE,
        .channels = 1,
        .position = { SPA_AUDIO_CHANNEL_MONO },
    };
    const struct spa_pod *params[] = {
        spa_format_audio_raw_build(&builder, SPA_PARAM_EnumFormat, &info),
    };
    result = pw_stream_connect(mic->stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
                               PW_STREAM_FLAG_MAP_BUFFERS, params, 1);
    if (result < 0)
        goto done;

    mic->registry = pw_core_get_registry(core, PW_VERSION_REGISTRY, 0);
    if (!mic->registry) {
        result = -ENOMEM;
        goto done;
    }
    pw_registry_add_listener(mic->registry, &registry_listener, &registry_events, mic);
    result = pw_main_loop_run(mic->main);
    spa_hook_remove(&registry_listener);
    pw_proxy_destroy((struct pw_proxy *)mic->registry);
done:
    if (mic->stream)
        pw_stream_destroy(mic->stream);
    mic->stream = NULL;
    spa_hook_remove(&core_listener);
    return result;
}

/* Borrow all arguments until this function returns. Closing the peer ends
 * the loop even with no listeners. No process-wide signal handlers. */
int kairpods_mic_run(int fd, const char *node, const char *description)
{
    HdMic mic = { .fd = fd };
    int result = -ENOTSUP;
    if (!open_decoder(&mic))
        goto done;
    pw_init(NULL, NULL);
    result = -ENOMEM;
    mic.main = pw_main_loop_new(NULL);
    if (mic.main) {
        mic.loop = pw_main_loop_get_loop(mic.main);
        struct spa_source *io = pw_loop_add_io(mic.loop, fd, SPA_IO_IN | SPA_IO_HUP | SPA_IO_ERR,
                                               false, on_audio, &mic);
        mic.timer = pw_loop_add_timer(mic.loop, on_timeout, &mic);
        struct pw_context *context = pw_context_new(mic.loop, NULL, 0);
        if (context && io && mic.timer) {
            struct pw_core *core = pw_context_connect(context, NULL, 0);
            if (core) {
                result = run_source(&mic, core, node, description);
                pw_core_disconnect(core);
            } else {
                result = -errno;
            }
        }
        if (context)
            pw_context_destroy(context);
        if (mic.timer)
            pw_loop_destroy_source(mic.loop, mic.timer);
        if (io)
            pw_loop_destroy_source(mic.loop, io);
        pw_main_loop_destroy(mic.main);
    }
    pw_deinit();
done:
    avcodec_free_context(&mic.codec);
    av_packet_free(&mic.packet);
    av_frame_free(&mic.frame);
    return result;
}
