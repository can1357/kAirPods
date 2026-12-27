// SPDX-License-Identifier: GPL-3.0-or-later
// Private test client. Keep the same link while stdin pauses/resumes capture.
// Report one byte per buffer so the test never has to parse a file header.
#include <math.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>
#include <unistd.h>

static struct pw_stream *stream;

static void control(void *data, int fd, uint32_t mask)
{
    char command;
    if (read(fd, &command, 1) == 1)
        pw_stream_set_active(stream, command == '1');
}

static void process(void *data)
{
    struct pw_buffer *b = pw_stream_dequeue_buffer(stream);
    if (!b)
        return;
    struct spa_data *d = &b->buffer->datas[0];
    if (d->data && d->chunk->offset <= d->maxsize && d->chunk->size <= d->maxsize - d->chunk->offset) {
        const float *pcm = SPA_MEMBER(d->data, d->chunk->offset, float);
        uint8_t signal = 0;
        for (size_t i = 0; i < d->chunk->size / sizeof(float); i++)
            if (isfinite(pcm[i]) && fabsf(pcm[i]) > 1e-7f)
                signal = 1;
        if (write(STDOUT_FILENO, &signal, 1) != 1)
            exit(1);
    }
    pw_stream_queue_buffer(stream, b);
}

int main(int argc, char **argv)
{
    if (argc != 2)
        return 1;
    pw_init(NULL, NULL);
    struct pw_main_loop *main = pw_main_loop_new(NULL);
    struct pw_loop *loop = pw_main_loop_get_loop(main);
    const struct pw_stream_events events = { PW_VERSION_STREAM_EVENTS, .process = process };
    stream = pw_stream_new_simple(loop, argv[1], pw_properties_new(PW_KEY_NODE_NAME, argv[1], NULL),
                                  &events, NULL);
    uint8_t buf[512];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(buf, sizeof(buf));
    struct spa_audio_info_raw raw = {
        .format = SPA_AUDIO_FORMAT_F32, .channels = 1, .rate = 16000,
        .position = { SPA_AUDIO_CHANNEL_MONO },
    };
    const struct spa_pod *params[] = {
        spa_format_audio_raw_build(&builder, SPA_PARAM_EnumFormat, &raw),
    };
    if (pw_stream_connect(stream, PW_DIRECTION_INPUT, PW_ID_ANY,
                          PW_STREAM_FLAG_INACTIVE | PW_STREAM_FLAG_MAP_BUFFERS, params, 1) < 0)
        return 1;
    pw_loop_add_io(loop, STDIN_FILENO, SPA_IO_IN, false, control, NULL);
    return pw_main_loop_run(main);
}
