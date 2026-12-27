import subprocess, sys, time
program, seconds = sys.argv[1], float(sys.argv[2])
data = "\0".join('v{"a":[%d,2.5,"abc"],"b":{"c":null,"name":"text %d"},"list":[1,2,3,4,5,6,7,8]}' % (i, i) for i in range(2000)).encode()
runs = hung = 0; slowest = 0; end = time.time() + seconds
while time.time() < end:
    since = time.time()
    try: subprocess.run([program], input=data, capture_output=True, timeout=20, check=True); slowest = max(slowest, time.time() - since)
    except subprocess.SubprocessError as e: hung += 1; print("run", runs, type(e).__name__, flush=True)
    runs += 1
print(f"PYTHON {program}: {runs} runs, {hung} hung, slowest other run {slowest*1000:.0f} ms", flush=True)
