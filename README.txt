HTML Game Booster
=================

Makes HTML games (Twine: SugarCube and Harlowe) load much faster, without moving them.

This is a basic tool I built for myself and decided to share. If you're a casual player,
use the full version described under "How to use", because it's the easy option. The copy
and paste code is for developers and coders who want to adapt it to their own games, at
their own risk.

WARNING: USE AT YOUR OWN RISK
This tool changes copies of game files, reads large amounts of data into RAM and runs
scripts on your PC. Using it is your own choice, and you are responsible for what happens.
It comes with no guarantee of any kind. The authors are not responsible for anything that
goes wrong, including broken games, lost saves, lost data or any other damage. Keep backups
of your games and saves. See LICENSE for the full terms.

How to use
  1. Drag a game's .html file (or the whole game folder) onto "HTML Game Booster.exe".
     Or double-click "HTML Game Booster.exe" and pick the file(s).
  2. Two files appear next to the game:
       "<game> - Turbo.bat"     double-click this to play
       "<game> - Boosted.html"  the boosted copy it opens
     If the game has oversized pictures, a "<game> - Boosted images" folder appears too.
     It holds the lighter copies described under "Big pictures". Keep it next to the game.
  The original file is never changed. Saves carried over in testing, but this isn't
  guaranteed, so use it at your own risk and back them up first.
  After a game update, just boost the new version again.
  Games boosted with the old Python version (1.x) need boosting again once, with the exe.

Copy and paste version (nothing to run)
  For developers and coders who want to add it to a game's HTML by hand, at their own
  risk. Casual players should use the full version above.
  Open "Copy Paste Code.txt". It has step-by-step instructions at the top, and you copy
  the whole file into the game's .html using Notepad++ or any plain text editor.
  - You get the load radius, image cache and in-game panel.
  - You don't get the Turbo Engine, so the whole game isn't loaded into RAM and nothing
    is cleared on close. The browser handles memory as usual.
  - You don't get the lighter copies of oversized pictures.
  - It doesn't know which files the game really has, so "Missing/failed" in the panel
    can be high. That's harmless. Each missing file is only tried once.
  - After changing booster.js, rebuild it with: html-game-booster.exe --make-paste

Turbo Engine (built into HTML Game Booster.exe)
  A game on a hard drive is slow because every file costs a disk seek. The engine
  opens the game right away, then loads its files into the Windows file cache in the
  background, in the order they sit on the disk.
  - RAM limit: choose 2, 4 or 8 GB in the in-game panel (4 GB by default). 8 GB is the
    maximum, and other values are ignored. The limit is remembered for the next launch.
  - Raising it takes effect right away. Lowering it stops further loading, and what's
    already in RAM stays until you close the game.
  - It looks for file names in the game's own .js files as well as in the story.
  - Within the limit it reads images, sounds and scripts whole, then the opening 2 MB of
    each video (and its last 256 KB, where many keep their index), then the rest of the
    videos with whatever is left. To change the size of the opening, edit VIDEO_HEAD in
    src/engine.rs and build it again.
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
  - It uses a local connection (127.0.0.1) that only local game pages can use. Each
    boosted game has its own id, so only that game's page keeps its engine running.
  - One engine runs per game folder. If you open a second game from the same folder,
    it opens straight away and shares the engine that's already running.
  - turbo_engine.log (next to the exe) shows what the last run did, including how much
    RAM it released.

In game
  Press Alt+B (or click the faint lightning button bottom-left) for the panel:
  stats, the load radius, the RAM limit, and switches for "Preload ahead",
  "Instant video start", "Keep clips playing" and "Clean up old screens".
  "Keep clips playing" loops muted clips that would otherwise play once and freeze, and
  starts muted ones the game never started. Clips with sound or player controls, and
  clips whose end the game waits for, are left alone.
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

  - Some games move between passages from script instead of links. For those it also
    follows the game's own data tables, and remembers where you went from each passage
    (kept in the browser, for this game only), so places you return to load ahead.

Big pictures
  A picture is unpacked to full size when it's drawn, and the game freezes until that's
  done, even with the file in RAM. A 6622x6313 icon shown at 100 pixels takes 167 MB.
  - When you boost a game, pictures much bigger than the screen get a lighter copy that
    still covers it (never under 1440 pixels on the short side). The originals stay as they are.
  - The folder can never take more than 100 MB per game, or a 50th of the drive's free space
    if that's less. The biggest pictures are done first. The rest, or all of them if the
    folder goes missing, use the originals.
    It doesn't grow while you play, and boosting again removes copies the game no longer uses.
  - The next passages' big pictures are drawn ahead, unseen, so they appear at once.
  - On PCs with 4 GB of RAM or less, fewer pictures are drawn ahead, to save memory.
  - Turn it off with "Smooth big pictures" in the panel.

Clean up old screens
  Many games add mouse and click handlers to the page each time a screen opens and never
  remove them. They pile up, keep every old screen in memory, and make the game slower the
  longer you play. When a screen adds the same handler again, the booster removes the one
  from the earlier visit. If something in a game stops responding, turn this off in the panel
  and reload the page.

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

Needs Windows 10 or 11 (64-bit). Nothing to install: HTML Game Booster.exe does
everything (boosting and the Turbo Engine), with the in-game script built in.
Keep the exe where it is: the Turbo launchers point at it. If you move it, boost the
games again.

Building from source
  Install Rust (https://rustup.rs), then in this folder run: cargo build --release
  The exe is target\release\html-game-booster.exe. booster.js is built into it, so
  rebuild after changing booster.js. Run the tests with: cargo test
