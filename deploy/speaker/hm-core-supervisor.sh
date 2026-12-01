#!/system/bin/sh
# hm-core speaker service supervisor — stage C1 (2026-11-08).
# Same supervision primitives as the audio firmware supervisor
# (deploy/dot2d/emos/start_server.sh in the gateway repo): respawn loop,
# fast-exit swap to the other slot, capped logs (eMMC-light), TERM handling.
# Spawned by start_server.sh after /run/net-up; the audio chain never
# depends on this process (independent failure domains, by design).
#
# Layout: /data/hm/{bin/{core_a,core_b,current},web/,data/,supervisor.log}

# /data/hm/tools (last) holds the seed's busybox applets on an older FireOS
# base that has no toybox (no tail, wc, awk — measured on dot2-c 2026-11-14).
# Inert on emOS: the directory does not exist there.
export PATH=/sbin:/system/bin:/system/xbin:/data/hm/tools

# emOS ships no netd: loopback stays DOWN at boot (verified 2026-11-08) and
# the core's gateway listener binds 127.0.0.1:8932. Idempotent.
ip link set lo up 2>/dev/null || ifconfig lo 127.0.0.1 up 2>/dev/null

DIR=/data/hm
BINDIR=$DIR/bin
# RAM log: /run is the 4 MB tmpfs on emOS (wiped at boot). FireOS has no /run
# and its / is read-only, so the FireOS form of the same node logs to /tmp
# (found on dot2-c 2026-11-14: the hardcoded path made the core unable to
# start at all, because the redirect fails before the binary is exec'd).
if [ -d /run ] && [ -w /run ]; then LOGDIR=/run; else LOGDIR=/tmp; fi
LOG=$LOGDIR/hm-core.log
MAX_LOG=393216                # 384 KiB cap: leaves headroom inside 4 MiB /run tmpfs
KEEP_LOG=65536
NET_LOG_MAX=131072            # 128 KiB cap for /run/net.log* (ntpd O_APPEND inode)
SUP_LOG=$DIR/supervisor.log
SUP_MAX=65536
SUP_KEEP=32768
MIN_RUNTIME=15
MAX_ATTEMPTS=3

# LAN console, multi-gateway (:8932, Bearer-authenticated for non-loopback)
# and UDP discovery (:8933): emOS INPUT policy is DROP; allow private RFC1918
# and Tailscale subnets idempotently on every supervisor start.
for CIDR in 192.168.0.0/16 10.0.0.0/8 172.16.0.0/12 100.64.0.0/10; do
    iptables -C INPUT -p tcp --dport 8930 -s "$CIDR" -j ACCEPT 2>/dev/null || \
        iptables -I INPUT -p tcp --dport 8930 -s "$CIDR" -j ACCEPT 2>/dev/null
    iptables -C INPUT -p tcp --dport 8932 -s "$CIDR" -j ACCEPT 2>/dev/null || \
        iptables -I INPUT -p tcp --dport 8932 -s "$CIDR" -j ACCEPT 2>/dev/null
    iptables -C INPUT -p udp --dport 8933 -s "$CIDR" -j ACCEPT 2>/dev/null || \
        iptables -I INPUT -p udp --dport 8933 -s "$CIDR" -j ACCEPT 2>/dev/null
done

sup_log() {
    if [ -f "$SUP_LOG" ]; then
        SIZE=$(wc -c < "$SUP_LOG" 2>/dev/null)
    else
        SIZE=0
    fi
    if [ "$SIZE" -gt "$SUP_MAX" ]; then
        tail -c $SUP_KEEP "$SUP_LOG" > "${SUP_LOG}.tmp" 2>/dev/null
        mv "${SUP_LOG}.tmp" "$SUP_LOG" 2>/dev/null
    fi
    UP=""
    if [ -r /proc/uptime ]; then
        read UP _REST < /proc/uptime 2>/dev/null
        UP=${UP%.*}
    fi
    echo "up=${UP}s wall=$(date '+%Y-%m-%d %H:%M:%S') $*" >> "$SUP_LOG"
}

# Query LOGDIR usage percentage and available KiB without relying on Android
# toolbox `df -Pk` (unsupported on emOS; `busybox df -k` works reliably).
logdir_df_line() {
    (busybox df -k "$LOGDIR" 2>/dev/null || df -Pk "$LOGDIR" 2>/dev/null || df -k "$LOGDIR" 2>/dev/null) | \
        awk 'NR>1 {for(i=2;i<=NF;i++) if($i ~ /^[0-9]+%$/ && $(i-1) ~ /^[0-9]+$/) {u=$i; sub(/%/,"",u); print u, $(i-1); exit}}'
}

truncate_if_over() {
    F="$1"
    CAP="$2"
    [ -f "$F" ] && [ ! -L "$F" ] || return 0
    SZ=$(wc -c < "$F" 2>/dev/null)
    if [ -n "$SZ" ] && [ "$SZ" -gt "$CAP" ] 2>/dev/null; then
        : > "$F" 2>/dev/null
    fi
}

# RAM log cap, same shape as the audio supervisor. Check every 60s and
# truncate in place if the tmpfs itself is >= 80% full or < 768 KiB free
# (avoiding ENOSPC when writing a backup copy onto a full /run).
SUP_PID=$$
(
    SLEEP_PID=0
    trap '[ "$SLEEP_PID" -gt 0 ] 2>/dev/null && kill "$SLEEP_PID" 2>/dev/null; exit 0' TERM INT
    while true; do
        sleep 60 &
        SLEEP_PID=$!
        wait $SLEEP_PID
        SLEEP_PID=0
        kill -0 "$SUP_PID" 2>/dev/null || exit 0
        STATS=$(logdir_df_line)
        USE=""
        FREE=""
        if [ -n "$STATS" ]; then
            set -- $STATS
            USE=$1
            FREE=$2
        fi
        if { [ -n "$USE" ] && [ "$USE" -ge 80 ] 2>/dev/null; } || \
           { [ -n "$FREE" ] && [ "$FREE" -lt 768 ] 2>/dev/null; }; then
            rm -f "${LOG}.1" 2>/dev/null
            : > "$LOG" 2>/dev/null
            if [ "$LOGDIR" = "/run" ]; then
                [ -f /run/net.log.1 ] && [ ! -L /run/net.log.1 ] && : > /run/net.log.1 2>/dev/null
                [ -f /run/net.log ] && [ ! -L /run/net.log ] && : > /run/net.log 2>/dev/null
            fi
            echo "[supervisor] emergency log truncate: ${LOGDIR} ${USE:-?}% full (${FREE:-?}KiB free)" >> "$LOG" 2>/dev/null
            continue
        fi
        if [ "$LOGDIR" = "/run" ]; then
            truncate_if_over /run/net.log.1 "$NET_LOG_MAX"
            truncate_if_over /run/net.log "$NET_LOG_MAX"
        fi
        SIZE=$(wc -c < "$LOG" 2>/dev/null)
        if [ -n "$SIZE" ] && [ "$SIZE" -gt "$MAX_LOG" ] 2>/dev/null; then
            if [ -z "$FREE" ] || [ "$FREE" -ge 1024 ] 2>/dev/null; then
                tail -c $KEEP_LOG "$LOG" > "${LOG}.1" 2>/dev/null
            else
                rm -f "${LOG}.1" 2>/dev/null
            fi
            : > "$LOG" 2>/dev/null
            echo "[supervisor] log trimmed: ${SIZE} bytes" >> "$LOG" 2>/dev/null
        fi
    done
) &
TRIM_PID=$!

CHILD=0
cleanup_trim() {
    if [ "$TRIM_PID" -gt 0 ] 2>/dev/null; then
        kill "$TRIM_PID" 2>/dev/null
        TRIM_PID=0
    fi
}
trap 'cleanup_trim' EXIT
trap 'sup_log "term signalled — core supervisor exiting"; [ "$CHILD" -gt 0 ] 2>/dev/null && kill "$CHILD" 2>/dev/null; cleanup_trim; [ "$CHILD" -gt 0 ] 2>/dev/null && wait "$CHILD" 2>/dev/null; exit 0' TERM INT

# Speaker runtime env: loopback gateway link (firmware dials 127.0.0.1:8932;
# paired LAN Cores auto-promote :8932 to 0.0.0.0 for Bearer-authenticated
# multi-gateway clients unless HM_GATEWAY_LOCK_LOOPBACK=1), LAN-facing console,
# DoH resolver (this network's router does not answer the speaker's DNS),
# HTTP-Date clock bootstrap for cold boots.
export HM_DATA_DIR=$DIR/data
export HM_BIND=0.0.0.0:8930
export HM_GATEWAY_BIND=127.0.0.1:8932
export HM_WEB_DIR=$DIR/web
export HM_RESOLVER=doh
export HM_TIME_BOOTSTRAP=1
# D/CPU task 2026-11-10: cpu0 kernel/network, cpu1 audio firmware, cpu2 core.
# Opt-in inside hm-core: unset/failed = scheduler's choice (logged, not fatal).
export HM_CORE_CPU=2
export RUST_LOG=${RUST_LOG:-hm_core=info,tower_http=info}

[ -e $BINDIR/current ] || ln -sf $BINDIR/core_a $BINDIR/current
attempt=0
round=0
sup_log "boot slot=$(readlink $BINDIR/current 2>/dev/null)"

while true; do
    START_TIME=$(date +%s)
    $BINDIR/current >> $LOG 2>&1 &
    CHILD=$!
    wait $CHILD
    EXIT_CODE=$?
    END_TIME=$(date +%s)
    RUNTIME=$(( END_TIME - START_TIME ))
    LOG_TAIL=$(tail -6 $LOG 2>/dev/null)
    sup_log "exit code=$EXIT_CODE ran=${RUNTIME}s; log tail: $LOG_TAIL"

    if [ $RUNTIME -ge $MIN_RUNTIME ]; then
        attempt=0
        sup_log "exit code=$EXIT_CODE ran=${RUNTIME}s — restarting"
        sleep 2
        continue
    fi

    attempt=$(( attempt + 1 ))
    sup_log "fast-exit ${attempt}/${MAX_ATTEMPTS} code=$EXIT_CODE ran=${RUNTIME}s"
    if [ $attempt -lt $MAX_ATTEMPTS ]; then
        sleep 3
        continue
    fi

    attempt=0
    round=$(( round + 1 ))
    if [ $round -ge 2 ]; then
        # This core supervisor does not launch EchoMuse. The device firmware
        # supervisor still does: start_server.sh sets
        # ECHOMUSE_FALLBACK=/data/local/bin/start_server.echomuse.sh, and
        # server_a/server_b are still installed, so two failed boots still
        # fall back to EchoMuse. That script is removed with the adapter
        # (gateway PR #3 plus the manual on-device install, gateway issue #8).
        # Here the audio chain keeps working without core; retry slowly.
        sup_log "both rounds failed — retrying with backoff"
        sleep 30
        continue
    fi

    CURRENT=$(readlink $BINDIR/current 2>/dev/null)
    case "$CURRENT" in
        core_a) FALLBACK_SLOT=core_b ;;
        core_b) FALLBACK_SLOT=core_a ;;
        *) FALLBACK_SLOT=core_a ;;
    esac
    if [ ! -x "$BINDIR/$FALLBACK_SLOT" ]; then
        FALLBACK_SLOT=core_a
    fi
    ln -sf "$FALLBACK_SLOT" $BINDIR/current
    sup_log "slot swap $CURRENT -> $FALLBACK_SLOT after $MAX_ATTEMPTS fast exits"
done
