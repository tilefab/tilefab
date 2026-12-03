#!/usr/bin/env python3
"""End-to-end check of the prompt session (`tilefab::Session`, the `session` example) in a
pty with a terminal emulator.

Scenarios:

  * `session`: background output while typing keeps the edited line; the submitted line
    stays visible with its prompt, followed by the response; a resize to 120 x 36 is
    reported as `Resized { cols: 120, rows: 36 }`; Ctrl+C on a line is reported as
    `Interrupted`, the line stays above with `^C` and the prompt is empty again;
    `quit` finishes the session, prints its message and restores cooked mode;
  * `status`: two tasks drawn as status rows (line widgets) above the prompt; each prints its
    last line and leaves the status area in one frame, without a blank row;
  * `ticker`: a thread drives a `ticker` status row through a `SessionStatus`; the row changes
    while no key is typed, and the prompt stays usable meanwhile (edited line, response);
  * `signals` (Unix): SIGTERM gives `Terminated`, the program finishes normally and exits
    with 143; a second SIGTERM 1.5 s later, during a deliberately slow shutdown, exits with
    143 within 1 s, cooked mode restored; two SIGTERM sent together do not force the exit;
    SIGHUP (twice) and closing the pty let the slow shutdown complete, and the process
    exits with 129 without hanging; a SIGTERM after `finish`, while the program sleeps,
    ends it at once with 143.

Usage:

    cargo build -p tilefab --example session --features signals
    tools/.venv/bin/python tools/check_session.py [--rows 24] [--cols 100] [--prefill 40]

Exit code: 0 if everything passes, 1 otherwise.
"""

from __future__ import annotations

import argparse
import os
import signal
import sys
import termios
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from pty_harness import Term  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
BIN = ROOT / "target" / "debug" / "examples" / "session"


class Check:
    def __init__(self) -> None:
        self.failures: list[str] = []

    def ok(self, condition: bool, message: str) -> None:
        if not condition:
            self.failures.append(message)
            print("    FAILED: " + message)


def launch(rows: int, cols: int, prefill: int, args: list[str] | None = None, env: dict | None = None) -> Term:
    """Start the example after `prefill` lines, the way a shell would leave the screen."""
    filler = "; ".join(f"echo prefill {i}" for i in range(prefill)) or "true"
    command = " ".join(f"'{arg}'" for arg in [str(BIN), *(args or [])])
    term = Term(["/bin/sh", "-c", f"{filler}; exec {command}"], rows=rows, cols=cols, env=env)
    term.wait_for(">", timeout=10.0)
    term.wait_idle(0.3)
    return term


def cooked(term: Term) -> bool:
    attrs = termios.tcgetattr(term.fd)[3]
    return bool(attrs & termios.ICANON) and bool(attrs & termios.ECHO)


def prompt_row(term: Term) -> str:
    rows = [line for line in term.screen_lines() if line.startswith(">")]
    return rows[-1] if rows else ""


def scenario_session(rows: int, cols: int, prefill: int) -> list:
    check = Check()
    term = launch(rows, cols, prefill)
    # Typing while the ticks are printed above.
    term.send("hel")
    term.run_for(1.3)
    check.ok("tick 2" in term.all_text(), "no background output")
    check.ok(prompt_row(term) == "> hel", "edited line while output arrives: %r" % prompt_row(term))
    term.send("lo\r")
    check.ok(term.wait_for("you typed: hello"), "no response to the submitted line")
    lines = term.all_lines()
    echo = [i for i, line in enumerate(lines) if line == "> hello"]
    response = [i for i, line in enumerate(lines) if line == "you typed: hello"]
    check.ok(bool(echo) and bool(response) and echo[0] < response[0], "the submitted line is not shown with its prompt before the response")
    term.resize(36, 120)
    check.ok(term.wait_for("resized 120x36"), "resize not reported as 120x36")
    # Ctrl+C on a line abandons it, readline-style: kept above with `^C`, an empty prompt.
    term.send("draft\x03")
    check.ok(term.wait_for("interrupted"), "Ctrl+C not reported")
    check.ok("> draft^C" in term.all_lines(), "the abandoned line is not shown with ^C")
    term.wait_idle(0.3)
    check.ok(prompt_row(term) == ">", "the line was not cleared by Ctrl+C: %r" % prompt_row(term))
    term.send("quit\r")
    start = time.monotonic()
    code = term.wait_exit(5.0)
    exit_time = time.monotonic() - start
    check.ok(code == 0, "exit code %r after quit" % code)
    check.ok("bye" in term.all_text(), "the finish message is missing")
    check.ok("finished" in term.all_text(), "no output after the session")
    check.ok(cooked(term), "terminal left in raw mode")
    if check.failures:
        print("    exited %.2f s after quit; bytes read after the exit: %r" % (exit_time, term.pump(0.5)))
        dump(term)
    term.close()
    return check.failures


def dump(term: Term) -> None:
    """Print what the emulator shows, to diagnose a failure on a machine out of reach (CI)."""
    print("    scrollback (last 10 lines):")
    for line in term.scrollback[-10:]:
        print("      | %s" % line)
    print("    screen (%dx%d, cursor %r):" % (term.cols, term.rows, term.cursor()))
    for i, line in enumerate(term.screen_lines()):
        print("      %2d| %s" % (i, line))
    print("    last bytes: %r" % bytes(term.raw[-600:]))


def scenario_status(rows: int, cols: int, prefill: int) -> list:
    """Two tasks shown as status rows above the prompt while output scrolls above them; each
    one prints its last line and leaves the status area in the same frame: no blank row."""
    check = Check()
    term = launch(rows, cols, prefill, ["--quiet"])
    term.send("task alpha\r")
    term.send("task beta\r")
    term.run_for(0.8)
    lines = term.screen_lines()
    p = max(i for i, line in enumerate(lines) if line.startswith(">"))
    status = lines[p - 2 : p]
    check.ok(
        any(line.startswith("alpha") for line in status) and any(line.startswith("beta") for line in status),
        "no status rows above the prompt: %r" % lines[max(0, p - 4) : p + 1],
    )
    check.ok(any("%" in line for line in status), "no progress in the status rows: %r" % status)
    check.ok(term.wait_for("task beta done", timeout=6.0), "the tasks did not end")
    term.wait_idle(0.5)
    lines = term.screen_lines()
    p = max(i for i, line in enumerate(lines) if line.startswith(">"))
    check.ok(p == rows - 1, "prompt on row %d after the tasks, expected %d" % (p, rows - 1))
    check.ok(lines[p - 1].startswith("task ") and lines[p - 1].endswith(" done"), "blank or stale row above the prompt: %r" % lines[p - 3 : p + 1])
    check.ok("task alpha done" in term.all_text(), "the first task's last line is missing")
    term.send("quit\r")
    check.ok(term.wait_exit(5.0) == 0, "the program did not quit")
    term.close()
    return check.failures


def ticker_row(term: Term) -> str:
    rows = [line for line in term.screen_lines() if line.startswith("ticker")]
    return rows[-1] if rows else ""


def scenario_ticker(rows: int, cols: int, prefill: int) -> list:
    """A status row updated by a background thread keeps moving while no key is typed, and the
    prompt stays usable while it moves."""
    check = Check()
    term = launch(rows, cols, prefill, ["--quiet", "--ticker"])
    seen = set()
    for _ in range(6):
        term.run_for(0.3)
        seen.add(ticker_row(term))
    seen.discard("")
    check.ok(len(seen) >= 3, "the ticker row did not change without input: %r" % sorted(seen))
    check.ok(all("%" in row for row in seen), "no progress in the ticker row: %r" % sorted(seen))
    term.send("hel")
    term.run_for(0.6)
    check.ok(prompt_row(term) == "> hel", "edited line while the row moves: %r" % prompt_row(term))
    lines = term.screen_lines()
    p = max(i for i, line in enumerate(lines) if line.startswith(">"))
    check.ok(lines[p - 1].startswith("ticker"), "the ticker row is not right above the prompt: %r" % lines[max(0, p - 2) : p + 1])
    term.send("lo\r")
    check.ok(term.wait_for("you typed: hello"), "no response to the submitted line")
    term.send("quit\r")
    check.ok(term.wait_exit(5.0) == 0, "the program did not quit")
    check.ok(not any(line.startswith("ticker") for line in term.screen_lines()), "the ticker row is left on screen after quit")
    check.ok(cooked(term), "terminal left in raw mode")
    term.close()
    return check.failures


def scenario_signals(rows: int, cols: int, prefill: int) -> list:
    check = Check()
    quiet = ["--quiet"]

    # SIGTERM: the normal shutdown, then 143.
    term = launch(rows, cols, prefill, quiet)
    os.kill(term.pid, signal.SIGTERM)
    check.ok(term.wait_for("terminated by Terminate"), "SIGTERM not reported")
    code = term.wait_exit(5.0)
    check.ok(code == 143, "exit code %r after SIGTERM, expected 143" % code)
    check.ok("bye" in term.all_text(), "SIGTERM: the shutdown did not run")
    check.ok(cooked(term), "SIGTERM: terminal left in raw mode")
    term.close()

    # A second SIGTERM 1.5 s later forces the exit within 1 s.
    term = launch(rows, cols, prefill, quiet, {"TILEFAB_SESSION_SLOW_EXIT": "10000"})
    os.kill(term.pid, signal.SIGTERM)
    check.ok(term.wait_for("slow shutdown"), "slow shutdown not started")
    term.run_for(1.5)
    os.kill(term.pid, signal.SIGTERM)
    start = time.monotonic()
    code = term.wait_exit(3.0)
    elapsed = time.monotonic() - start
    check.ok(code == 143, "forced exit code %r, expected 143" % code)
    check.ok(elapsed < 1.0, "forced exit took %.2f s" % elapsed)
    check.ok(cooked(term), "forced exit: terminal left in raw mode")
    term.close()

    # Two SIGTERM sent together: the second one is the same request, no forced exit.
    term = launch(rows, cols, prefill, quiet, {"TILEFAB_SESSION_SLOW_EXIT": "2000"})
    os.kill(term.pid, signal.SIGTERM)
    os.kill(term.pid, signal.SIGTERM)
    code = term.wait_exit(6.0)
    check.ok(code == 143, "exit code %r after a double SIGTERM" % code)
    check.ok("bye" in term.all_text(), "double SIGTERM: the shutdown was cut short")
    term.close()

    # SIGHUP, twice and again later: never a forced exit; the slow shutdown completes.
    term = launch(rows, cols, prefill, quiet, {"TILEFAB_SESSION_SLOW_EXIT": "2000"})
    os.kill(term.pid, signal.SIGHUP)
    os.kill(term.pid, signal.SIGHUP)
    term.run_for(1.2)
    os.kill(term.pid, signal.SIGHUP)
    code = term.wait_exit(6.0)
    check.ok(code == 129, "exit code %r after SIGHUP, expected 129" % code)
    check.ok("bye" in term.all_text(), "SIGHUP: the shutdown was cut short")
    term.close()

    # After `finish`: the program sleeps 5 s; a SIGTERM ends it at once.
    term = launch(rows, cols, prefill, quiet, {"TILEFAB_SESSION_SLEEP_AFTER": "5000"})
    term.send("quit\r")
    check.ok(term.wait_for("sleeping 5000 ms"), "the program did not reach its sleep after finish")
    os.kill(term.pid, signal.SIGTERM)
    start = time.monotonic()
    code = term.wait_exit(3.0)
    elapsed = time.monotonic() - start
    check.ok(code == 143, "exit code %r after a SIGTERM following finish, expected 143" % code)
    check.ok(elapsed < 1.0, "SIGTERM after finish took %.2f s" % elapsed)
    term.close()

    # Closing the pty: the terminal is gone, the program must still exit, with 129.
    term = launch(rows, cols, prefill, quiet, {"TILEFAB_SESSION_SLOW_EXIT": "1500"})
    os.close(term.fd)
    deadline = time.monotonic() + 8.0
    code = None
    while time.monotonic() < deadline:
        done, status = os.waitpid(term.pid, os.WNOHANG)
        if done:
            code = os.waitstatus_to_exitcode(status)
            break
        time.sleep(0.05)
    check.ok(code == 129, "exit code %r after the pty closed, expected 129" % code)
    if code is None:
        os.kill(term.pid, signal.SIGKILL)
        os.waitpid(term.pid, 0)
    return check.failures


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rows", type=int, default=24)
    parser.add_argument("--cols", type=int, default=100)
    parser.add_argument("--prefill", type=int, default=40)
    args = parser.parse_args()
    if not BIN.exists():
        print("%s not found: run `cargo build -p tilefab --example session --features signals`" % BIN, file=sys.stderr)
        return 2
    total = 0
    for name, fn in [("session", scenario_session), ("status", scenario_status), ("ticker", scenario_ticker), ("signals", scenario_signals)]:
        print("  %s (%dx%d, prefill=%d)" % (name, args.rows, args.cols, args.prefill))
        failures = fn(args.rows, args.cols, args.prefill)
        total += len(failures)
        print("    OK" if not failures else "    %d failure(s)" % len(failures))
    return 1 if total else 0


if __name__ == "__main__":
    sys.exit(main())
