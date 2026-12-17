"""Keep a detailed 2560x1600 Xvfb desktop visible to the loopback peer."""
import subprocess
import sys
import tkinter as tk


def main():
    if len(sys.argv) < 3 or sys.argv[1] != "--xvfb":
        raise SystemExit("usage: dense_video.py --xvfb COMMAND [ARG ...]")
    root = tk.Tk()
    assert (root.winfo_screenwidth(), root.winfo_screenheight()) == (2560, 1600)
    root.overrideredirect(True)
    root.geometry("2560x1600+0+0")
    canvas = tk.Canvas(root, highlightthickness=0, bg="#edf3ff")
    canvas.pack(fill="both", expand=True)
    # A blank desktop compresses into too few RTP packets to expose receive
    # queue overflow. Vary each line so a single keyframe spans many bursts.
    for row in range(70):
        for col in range(7):
            canvas.create_text(
                366 * col + 5, row * 23 + 10, anchor="w", font=("DejaVu Sans", 11),
                fill="#264e77", text=f"Row {row}  -  column {col}  |  2026  |  CyberHand  {row*col}",
            )
    root.update()
    assert canvas.winfo_viewable() and (canvas.winfo_width(), canvas.winfo_height()) == (2560, 1600)
    # Keep handling expose events until the real receiver has decoded the
    # frame. Propagate its exit status so a missing fragment fails the job.
    with subprocess.Popen(sys.argv[2:]) as peer:
        while peer.poll() is None:
            root.update()
            root.after(10)
        return peer.returncode


if __name__ == "__main__":
    sys.exit(main())
