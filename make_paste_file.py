"""Builds "Copy Paste Code.txt" from booster.js. Run this again after changing booster.js."""
import re
from pathlib import Path

from boost_game import BEGIN, END, HERE

INSTRUCTIONS = """HTML GAME BOOSTER: COPY AND PASTE VERSION

WARNING: USE AT YOUR OWN RISK
Editing a game's file can break the game or damage your saves. Using this code is your own
choice, and you are responsible for what happens. It comes with no guarantee of any kind. The
authors are not responsible for anything that goes wrong, including broken games, lost saves,
lost data or any other damage. Always keep a backup. If you share a changed game, it is up to
you to make sure you are allowed to.

HOW TO USE
1. Make a backup copy of your game's .html file.
2. In this file, press Ctrl+A, then Ctrl+C. It is safe to copy all of it, including this note.
3. Open the game's .html file in Notepad++ (or another plain text editor).
4. Press Ctrl+End to jump to the end of the file.
5. Find the last </body> near the end. Click just before it. If there is no </body>, stay at the very end.
6. Press Ctrl+V, then Ctrl+S.
7. Open the game. Press Alt+B in game to see the panel.

TO REMOVE IT
Delete everything from the HTML-GAME-BOOSTER:BEGIN line to the HTML-GAME-BOOSTER:END line, or restore your backup.

WHAT THIS VERSION DOES
Loads images, videos and sounds up to 3 clicks ahead of the player, for Twine games (SugarCube and Harlowe).
It does not load the whole game into RAM. That needs the full tool with Python:
https://github.com/gameanimeking-coder/html-game-booster
"""


def main():
    code = (HERE / "booster.js").read_text(encoding="utf-8")
    code = re.sub(r"</(script)", r"<\\/\1", code, flags=re.I)  # keep the tag from closing early
    license_text = (HERE / "LICENSE").read_text(encoding="utf-8")
    note = f"{INSTRUCTIONS}\n{license_text}"
    if "--" in note:
        raise ValueError("HTML comments can't contain two dashes in a row")
    text = f"{BEGIN}\n<!--\n{note}-->\n<script>\n{code}\n</script>\n{END}\n"
    if not text.isascii():
        raise ValueError("Keep this file plain ASCII so it pastes safely into any game's encoding")
    (HERE / "Copy Paste Code.txt").write_text(text, encoding="utf-8", newline="\r\n")
    print(f"Wrote Copy Paste Code.txt ({len(text) / 1024:.1f} KB)")


if __name__ == "__main__":
    main()
