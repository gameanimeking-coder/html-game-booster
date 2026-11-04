HTML Game Booster
=================

Makes HTML games (Twine: SugarCube and Harlowe) load much faster, without moving them.

How to use
  1. Drag a game's .html file (or the whole game folder) onto "Boost Game.bat".
     Or double-click "Boost Game.bat" and pick the file(s).
  2. Two files appear next to the game:
       "<game> - Turbo.bat"     double-click this to play
       "<game> - Boosted.html"  the boosted copy it opens
  The original file is never changed. Saves carry over in Chrome/Edge.
  After a game update, just boost the new version again.

Turbo Engine (turbo_engine.py)
  A game on a hard drive is slow because every file costs a disk seek. The engine
  opens the game right away, then loads its files into the Windows file cache in the
  background, in the order they sit on the disk.
  - RAM limit: choose 2, 4 or 8 GB in the in-game panel (4 GB by default). 8 GB is the
    maximum, and other values are ignored. The limit is remembered for the next launch.
  - Raising it takes effect right away. Lowering it stops further loading, and what's
    already in RAM stays until you close the game.
  - Within the limit it reads images, sounds and scripts whole, then the opening 2 MB of
    each video, then the rest of the videos with whatever is left. To change the size of
    the opening, edit VIDEO_HEAD at the top of the file.
  - Once it reaches the limit it waits, using no disk, until you raise it or close the game.
  - The limit covers what the engine reads and the decoded images the in-game script
    holds. Files the browser reads as you play also use the cache, and those are cleared
    on close too, but the browser's own memory use is up to the browser.
  - Steps back while the game is reading from the disk.
  - Runs only while the game is open. Close the game's tab or the browser, and about
    5 seconds later (so a page reload doesn't count) it clears the game's files from
    RAM and exits. Every launch therefore loads the game into RAM again.
  - If the browser puts the game's tab to sleep to save memory, that counts as closing.
    The tab still works when you return, just without the engine. Launch it again to
    get the speed back.
  - Only the game's own files are cleared. Other things Windows has cached are untouched.
  - It uses a local connection (127.0.0.1) that only local game pages can use.
  - turbo_engine.log shows what the last run did, including how much RAM it released.

In game
  Press Alt+B (or click the faint lightning button bottom-left) for the panel:
  stats, the load radius, the RAM limit, and switches for "Preload ahead" and
  "Instant video start".
  "Passages in range" shows how many passages each ring holds, nearest first.

Load radius (in-game script)
  The story works like a map: passages are places, links are routes. Everything within
  a few clicks of you loads in rings, and the rings move as you do.
  - 1 click away: images decoded, videos buffered, ready to show.
  - 2-3 clicks away: files read into RAM, nothing decoded, so they use little memory.
    These wait while nearer files load, and only start once the game has booted.
  - The link under your pointer is the way you're facing: it and what lies beyond it
    load first. Works with the keyboard too.
  - When memory runs short, whatever you've moved away from is dropped first.
  - Set the radius to 1, 2 or 3 clicks in the panel. It's remembered between sessions.

What else the in-game script does
  - Finds what each passage can show, including random picks from setup lists,
    and skips any file that isn't in the game folder.
  - Keeps up to 16 fully buffered videos ready and swaps them in when the
    game shows them, so clips start without a delay.
  - Holds decoded images up to the RAM limit. The browser decides whether they sit in
    RAM or VRAM; a web page can't choose.

What to expect
  - Opening the game file itself still takes about half a second, because the browser
    has to start the game's engine.
  - Files not yet read are as slow as before, so the first minutes after a restart
    improve as the sweep runs. Large games may not fit within the limit.

Needs Python 3 (the "py" launcher). Files: turbo_engine.py (loading engine),
booster.js (in-game script), boost_game.py (injector), Boost Game.bat (drag and drop).
Keep these together: the Turbo launchers point at this folder. If you move it,
boost the games again.
