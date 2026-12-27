#!/bin/sh
# Run from service/. Only the private test server can see the virtual source.
set -eu
runtime=$(mktemp -d)
export PIPEWIRE_RUNTIME_DIR=$runtime XDG_RUNTIME_DIR=$runtime PIPEWIRE_REMOTE=kairpods-test
export XDG_CONFIG_HOME=$runtime/config
mkdir -p "$XDG_CONFIG_HOME/pipewire/client.conf.d"
echo 'stream.properties = { adapter.auto-port-config = { mode = dsp } }' > "$XDG_CONFIG_HOME/pipewire/client.conf.d/ports.conf"
cat > "$runtime/test.conf" <<'EOF'
context.properties = { core.daemon = true core.name = kairpods-test }
context.spa-libs = {
    support.* = support/libspa-support
    audio.convert.* = audioconvert/libspa-audioconvert
}
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-access }
    { name = libpipewire-module-spa-node-factory }
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-link-factory }
]
context.objects = [
    { factory = spa-node-factory args = {
        factory.name = support.node.driver node.name = Dummy-Driver priority.driver = 20000
    } }
]
EOF
pipewire -c "$runtime/test.conf" &
server=$!
trap 'kill "$server" 2>/dev/null || true; wait "$server" || true; rm -rf "$runtime"' EXIT
cc -o "$runtime/recorder" tests/recorder.c $(pkg-config --cflags --libs libpipewire-0.3)
cargo test --locked --features hd-mic private_pipewire -- --ignored --nocapture
