#!/bin/sh
# Sample the memory of ONE running process at fixed intervals, for comparing
# the GTK and Qt frontends (see resonance_MEMORY-INVESTIGATION.md).
#   ./scripts/sample-rss.sh resonance-qt 300 10     # name, total seconds, interval
# Prints RssAnon / RssFile in kB from /proc/<pid>/smaps_rollup. The PID is
# resolved once, so a restart during the run is noticed and stops sampling.
set -eu
name="${1:?process name, e.g. resonance or resonance-qt}"
total="${2:-300}"
every="${3:-10}"
pid="$(pgrep -xo "$name")" || { echo "no process named $name" >&2; exit 1; }
echo "pid $pid ($name), $(tr '\0' ' ' < /proc/$pid/cmdline)"
echo "env: GSK_RENDERER=${GSK_RENDERER:-unset} QT_QPA_PLATFORM=${QT_QPA_PLATFORM:-unset}"
printf '%8s %12s %12s\n' seconds RssAnon_kB RssFile_kB
t=0
while [ "$t" -le "$total" ]; do
    [ -r "/proc/$pid/smaps_rollup" ] || { echo "process $pid exited" >&2; exit 1; }
    anon="$(awk '/^Anonymous:/{print $2}' "/proc/$pid/smaps_rollup")"
    file="$(awk '/^Rss:/{r=$2} /^Anonymous:/{a=$2} END{print r-a}' "/proc/$pid/smaps_rollup")"
    printf '%8s %12s %12s\n' "$t" "$anon" "$file"
    sleep "$every"
    t=$((t + every))
done
