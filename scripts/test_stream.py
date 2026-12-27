"""Copy engine bytes intact and timestamp each line in an independent lane log."""
import sys
import time

origin = float(sys.argv[1])
with open(sys.argv[2], "ab", buffering=0) as timeline:
    def stamp(line):
        timeline.write(b"%012.6f " % (time.time() - origin) + line)

    stamp(b"@@start\n")
    for line in sys.stdin.buffer:
        stamp(line)
        sys.stdout.buffer.write(line)
    stamp(b"@@end\n")
