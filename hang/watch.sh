# Whatever runs longer than 6 seconds is looked at once.
seen=" "
while true; do
  for name in json control; do
    for pid in $(pgrep -x $name); do
      case "$seen" in *" $pid "*) continue;; esac
      s=$(ps -o etime= -p $pid | tr -d ' ' | awk -F: '{print $(NF-1)*60+$NF}')
      if [ "${s:-0}" -ge 6 ]; then
        seen="$seen$pid "; parent=$(ps -o ppid= -p $pid | tr -d ' ')
        echo "=== $name $pid runs for $s s"; ps -o pid,ppid,stat,time,etime,command -p $pid,$parent
        sudo sample $pid 1 -file /dev/stdout 2>&1 | sed -n '/Call graph/,/Binary Images/p' | head -40
        sudo lsof -p $pid 2>/dev/null | grep -vE ' txt | cwd ' | head
        echo "--- parent"; sudo sample $parent 1 -file /dev/stdout 2>&1 | sed -n '/Call graph/,/Total number/p' | head -40
        sudo lsof -p $parent 2>/dev/null | grep -E 'unix|PIPE|KQUEUE' | head -20
        netstat -an -f unix 2>/dev/null | head -5
      fi
    done
  done
  sleep 2
done
