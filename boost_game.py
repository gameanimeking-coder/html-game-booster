"""HTML Game Booster - injects booster.js into a copy of an HTML game.

Usage: drag game .html files (or game folders) onto "Boost Game.bat",
       or double-click it and pick the files.
The original file is never modified; a "<name> - Boosted.html" copy and a
"<name> - Turbo.bat" launcher are written next to it.
"""
import json
import os
import re
import secrets
import sys
from pathlib import Path
from urllib.parse import unquote

from turbo_engine import GAME_ID_RE, find_refs, game_port, list_files

HERE = Path(__file__).resolve().parent
SUFFIX = " - Boosted"
BEGIN = "<!-- HTML-GAME-BOOSTER:BEGIN -->"
END = "<!-- HTML-GAME-BOOSTER:END -->"
BLOCK_RE = re.compile(re.escape(BEGIN) + r"[\s\S]*?" + re.escape(END))


def pick_files():
    import tkinter
    from tkinter import filedialog
    # Without this, Windows draws the dialog at 96 DPI and stretches it,
    # which makes it blurry on scaled (125%+) displays.
    if sys.platform == "win32":
        import ctypes
        try:
            ctypes.windll.shcore.SetProcessDpiAwareness(2)  # per-monitor
        except (AttributeError, OSError):
            try:
                ctypes.windll.user32.SetProcessDPIAware()
            except (AttributeError, OSError):
                pass
    root = tkinter.Tk()
    root.withdraw()
    names = filedialog.askopenfilenames(title="Pick the HTML game(s) to boost",
                                        filetypes=[("HTML games", "*.html *.htm")])
    root.destroy()
    return list(names)


def expand(paths):
    for p in map(Path, paths):
        if p.is_dir():
            for f in sorted(p.iterdir()):
                if f.is_file() and f.suffix.lower() in (".html", ".htm") and not f.stem.endswith(SUFFIX):
                    yield f
        elif p.is_file():
            yield p


def game_file_map(html_bytes, root):
    """What the in-game script needs to know about the game folder.

    Returns (files, fixes). files lists every game file, so the script never spends
    its limits on a path that doesn't exist, even one the game builds while running.
    fixes maps paths that don't resolve as written to the one file they can mean.
    """
    by_name = {}
    files = []
    for file, _ in list_files(str(root)):
        rel = os.path.relpath(file, root).replace("\\", "/")
        files.append(rel.lower())
        by_name.setdefault(rel.rsplit("/", 1)[-1].lower(), []).append(rel)
    fixes = {}
    for ref in set(find_refs(html_bytes)):
        text = ref.decode("utf-8", "replace")
        if "://" in text or "$" in text or len(text) > 240:
            continue
        rel = unquote(text).replace("\\", "/")
        if os.path.exists(os.path.join(root, rel)):
            continue
        found = by_name.get(rel.rsplit("/", 1)[-1].lower(), [])
        if len(found) == 1:
            fixes[text.lower()] = found[0]
    return files, fixes


def boost(path, script, root=None):
    html = path.read_text(encoding="utf-8", errors="surrogateescape")
    # Re-boosting a boosted file just refreshes the injected block, and keeps its id.
    old = GAME_ID_RE.search(html.encode("utf-8", "surrogateescape"))
    game_id = old.group(1).decode("ascii") if old else secrets.token_hex(8)
    html = BLOCK_RE.sub("", html)
    stem = path.stem if path.stem.endswith(SUFFIX) else path.stem + SUFFIX
    out = path.with_name(stem + path.suffix)
    files, fixes = game_file_map(html.encode("utf-8", "surrogateescape"), root or path.parent)
    data = json.dumps({"id": game_id, "port": game_port(game_id), "files": files, "paths": fixes},
                      separators=(",", ":")).replace("</", "<\\/")
    block = f"{BEGIN}<script>window.__gbData={data};</script>{script}{END}"
    lower = html.lower()
    at = lower.rfind("</body>")
    if at < 0:
        at = lower.rfind("</html>")
    if at < 0:
        at = len(html)
    html = html[:at] + block + html[at:]
    out.write_text(html, encoding="utf-8", errors="surrogateescape", newline="")
    write_launcher(out)
    return out, "<tw-storydata" in html or 'id="store-area"' in html or 'id="storeArea"' in html


def write_launcher(game):
    """Create "<game> - Turbo.bat": double-click it to load the game through the Turbo Engine."""
    def bat_quote(text):
        return str(text).replace("%", "%%")
    engine = bat_quote(HERE / "turbo_engine.py")
    name = game.stem[:-len(SUFFIX)] if game.stem.endswith(SUFFIX) else game.stem
    lines = ["@echo off", "chcp 65001 >nul",
             f'if not exist "{engine}" (',
             "  echo The Turbo Engine was not found. Boost this game again to fix this launcher.",
             "  pause",
             "  exit /b 1",
             ")",
             f'start "" pyw -3 "{engine}" "%~dp0{bat_quote(game.name)}"', ""]
    bat = game.with_name(f"{name} - Turbo.bat")
    bat.write_text("\r\n".join(lines), encoding="utf-8", newline="")


def main():
    paths = sys.argv[1:] or pick_files()
    booster = (HERE / "booster.js").read_text(encoding="utf-8")
    # Keep "</script>" inside the code from closing the tag early.
    booster = re.sub(r"</(script)", r"<\\/\1", booster, flags=re.I)
    block = f"<script>\n{booster}\n</script>"

    count = 0
    for f in expand(paths):
        try:
            out, twine = boost(f, block)
            print(f"Boosted: {out}")
            if not twine:
                print(f"  note: {f.name} is not a Twine game - only instant video start will help.")
            count += 1
        except Exception as e:  # keep going with the other files
            print(f"Failed:  {f} - {e}")

    if count:
        print("\nDone. Double-click the '... - Turbo.bat' file(s) to play. Press Alt+B in game for the booster panel.")
    else:
        print("No HTML files were boosted.")


if __name__ == "__main__":
    main()
