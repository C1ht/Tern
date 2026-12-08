#!/usr/bin/env bash
# Runs the live SSH tests against a throwaway, unprivileged sshd on 127.0.0.1.
set -euo pipefail

work=$(mktemp -d)
trap 'kill "$(cat "$work/sshd.pid" 2>/dev/null)" 2>/dev/null || true; rm -rf "$work"' EXIT

ssh-keygen -q -t ed25519 -N '' -f "$work/hostkey"
ssh-keygen -q -t ed25519 -N '' -f "$work/client"
ssh-keygen -q -t ed25519 -N 'secretphrase' -f "$work/client_enc"
cat "$work/client.pub" "$work/client_enc.pub" > "$work/authorized_keys"
port=${TERN_TEST_PORT:-22022}

cat > "$work/sshd_config" <<CONF
Port $port
ListenAddress 127.0.0.1
HostKey $work/hostkey
AuthorizedKeysFile $work/authorized_keys
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
PidFile $work/sshd.pid
CONF

"$(command -v sshd || echo /usr/sbin/sshd)" -f "$work/sshd_config"
sleep 0.5

XDG_DATA_HOME="$work/data" SSH_AUTH_SOCK= \
TERN_TEST_PORT=$port TERN_TEST_KEY="$work/client" TERN_TEST_ENC_KEY="$work/client_enc" \
    cargo test --bin tern live -- --ignored --nocapture
