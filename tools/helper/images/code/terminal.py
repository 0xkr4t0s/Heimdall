"""Runs a program on a terminal of its own and joins that terminal to stdin and stdout, which are pipes to
the helper (card K2). Python because it is in the image anyway and has what a terminal needs.

    python3 -I terminal.py COLSxROWS program [argument ...]

stdout is what the program writes, as it is. stdin is a row of messages: one byte for the kind, four for
the length (big endian), and the content.

    k   keys: the bytes the operator typed or pasted
    s   size: COLSxROWS

When stdin ends the helper is gone, and the program is told that its terminal was closed.
"""

import fcntl
import os
import pty
import select
import signal
import struct
import sys
import termios
import time

HEADER = 5
PIECE = 65536
# Keys the program hasn't read yet. Beyond it stdin waits.
WAITING = 1 << 20
# Seconds between looks at whether the program has ended.
CHECK_EVERY = 0.5
# Seconds in which what it wrote last is still passed on.
LAST_WORDS = 2


def set_size(terminal: int, size: str) -> None:
    cols, _, rows = size.partition("x")
    fcntl.ioctl(terminal, termios.TIOCSWINSZ, struct.pack("HHHH", int(rows), int(cols), 0, 0))


def main() -> int:
    size, program = sys.argv[1], sys.argv[2:]
    start, started = os.pipe()
    child, terminal = pty.fork()
    if child == 0:
        # Waits for the size, so that the first screen is drawn right.
        os.close(started)
        os.read(start, 1)
        os.execvp(program[0], program)
    os.close(start)
    set_size(terminal, size)
    os.close(started)
    os.set_blocking(terminal, False)

    typed, keys, listening, status, until = b"", b"", True, None, 0.0
    while True:
        reads = [terminal, 0] if listening and len(keys) < WAITING else [terminal]
        readable, writable, _ = select.select(reads, [terminal] if keys else [], [], CHECK_EVERY)
        if status is None:
            ended, status = os.waitpid(child, os.WNOHANG)
            status = status if ended else None
            until = time.monotonic() + LAST_WORDS
        elif terminal not in readable or time.monotonic() > until:
            break  # It ended. Something it started may live on and keep the terminal open.
        if terminal in readable:
            try:
                output = os.read(terminal, PIECE)
            except BlockingIOError:
                pass
            except OSError:  # The program, and all it started, let go of the terminal.
                break
            else:
                if not output:  # The same, on a Mac, where only the tests run this.
                    break
                while output:
                    output = output[os.write(1, output) :]
        if 0 in readable:
            piece = os.read(0, PIECE)
            if not piece:
                listening = False
                if status is None:
                    os.kill(child, signal.SIGHUP)
            typed += piece
            while len(typed) >= HEADER:
                kind, length = struct.unpack(">cI", typed[:HEADER])
                if len(typed) < HEADER + length:
                    break
                content, typed = typed[HEADER : HEADER + length], typed[HEADER + length :]
                if kind == b"k":
                    keys += content
                elif kind == b"s":
                    set_size(terminal, content.decode())
        if terminal in writable:
            try:
                keys = keys[os.write(terminal, keys) :]
            except BlockingIOError:
                pass
    if status is None:
        status = os.waitpid(child, 0)[1]
    # How the program ended is its own affair, unless it was killed: that is what running out of memory
    # looks like, and what Docker would say too.
    return 137 if os.waitstatus_to_exitcode(status) == -signal.SIGKILL else 0


if __name__ == "__main__":
    sys.exit(main())
