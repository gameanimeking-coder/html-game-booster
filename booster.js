/*! HTML Game Booster v2.1.4 - load-radius media preloader for HTML / Twine games.
 *  Injected by HTML Game Booster.exe. Safe to remove: delete the block between the
 *  HTML-GAME-BOOSTER markers, or just play the original (unboosted) file.
 *
 *  What it does:
 *   - Treats the story as a map: passages are places, links are routes, and everything
 *     within a few clicks of the player loads in rings, nearest first.
 *   - Nearby rings are decoded and buffered. Distant rings only get their files read.
 *   - The link under the pointer is the way the player faces, and loads first.
 *   - Finds the images, videos and sounds those passages (and the widgets and
 *     setup lists they use) can show, and loads them in the background.
 *   - Keeps a small pool of fully buffered <video> elements and swaps them in
 *     when the game inserts the same video, so clips start instantly.
 *   - Draws the next big pictures ahead, unseen and at screen size, and shows lighter
 *     copies of oversized ones, so they appear without freezing the game.
 *   - Follows the game's own data tables and the routes the player has taken before,
 *     for games that move between passages from script instead of links.
 *   - Removes page-wide handlers that earlier visits to a screen left behind, which would
 *     otherwise pile up and keep every old screen in memory.
 *   - Files it cannot hold in memory still get read once, which puts them in the
 *     Windows file cache: a big win when the game lives on a hard drive.
 */
(function () {
	'use strict';
	if (window.__gameBooster) return;

	var STORE_KEY = 'htmlGameBooster.settings';
	var settings = { enabled: true, swap: true, keepPlaying: true, smooth: true, tidy: true, button: true, radius: 3, ramGB: 4 };
	var RAM_CHOICES = [2, 4, 8]; // the most the booster may use. Nothing above 8 GB is accepted.
	try {
		var saved = JSON.parse(localStorage.getItem(STORE_KEY) || 'null');
		if (saved) for (var key in settings) if (key in saved) {
			if (key === 'radius') settings.radius = Math.min(3, Math.max(1, +saved.radius || 3));
			else if (key === 'ramGB') { if (RAM_CHOICES.indexOf(+saved.ramGB) !== -1) settings.ramGB = +saved.ramGB; }
			else settings[key] = !!saved[key];
		}
	} catch (e) {}
	function saveSettings() {
		try { localStorage.setItem(STORE_KEY, JSON.stringify(settings)); } catch (e) {}
	}

	var LIMITS = {
		videoPool: 16,      // buffered videos kept ready for instant swap
		imageBytes: settings.ramGB * 1073741824,  // decoded images kept referenced (the browser picks RAM or VRAM)
		audioPool: 8,
		radius: settings.radius,  // how many clicks ahead to load around the player (1-3, set in the panel)
		ringPassages: [1, 80, 120, 200],  // most passages taken per ring, so hub passages stay cheap
		near: { video: 16, image: 150, audio: 10 },   // rings 0-1: decoded and buffered, ready to show
		far: { video: 60, image: 300, audio: 10 },    // rings 2+: read once so the file is in RAM, then released
		farConcurrency: 2,
		sliceMs: 6,         // most time one step of the ring walk may hold the page
		hoverDelay: 80,     // ms a pointer must rest on a link before loading turns that way
		bootWait: 5000,     // ms to wait for the page's load event before loading anyway
		drawAhead: { count: 10, bytes: 268435456, minPixels: 700000 },  // big pictures kept drawn, ready to show
		routes: { perPassage: 8, passages: 500 },  // remembered moves between passages
		perSetupRef: 60,    // media strings taken from one setup.* object
		expandChars: 300000,
		concurrency: { video: 2, image: 4, audio: 1 },
		timeout: 12000
	};
	// Pictures drawn ahead take graphics memory, so a PC with little RAM keeps fewer of them.
	var deviceGB = navigator.deviceMemory || 0; // unknown in some browsers
	if (deviceGB && deviceGB <= 4) {
		LIMITS.drawAhead.count = deviceGB <= 2 ? 2 : 4;
		LIMITS.drawAhead.bytes = (deviceGB <= 2 ? 48 : 96) * 1048576;
	}

	var EXT = {
		video: /\.(webm|mp4|m4v|ogv|mov)$/i,
		image: /\.(webp|png|jpe?g|gif|avif|bmp|svg)$/i,
		audio: /\.(ogg|oga|mp3|wav|m4a|opus|flac|aac)$/i
	};
	var MEDIA_RE = /[^\s"'`()<>\[\]{}|,;=\\*]+\.(?:webm|mp4|m4v|ogv|mov|webp|png|jpe?g|gif|avif|bmp|svg|ogg|oga|mp3|wav|m4a|opus|flac|aac)(?![\w.])/gi;
	var LINK_RE = /\[\[([^\]]+)\]\]/g;
	var LABELLED_RE = /(?:link-goto:|<<(?:link|button)\s)\s*["']([^"']+)["'][\s,]+["']([^"']+)["']/g;
	var STR_RE = /"((?:[^"\\\n]|\\.){1,150})"|'((?:[^'\\\n]|\\.){1,150})'/g;
	var MACRO_RE = /<<\s*([A-Za-z][\w-]*)/g;
	var INCLUDE_RE = /<<\s*(?:include|display)\s+["']([^"']+)["']|\((?:display|include):\s*["']([^"']+)["']/g;
	var SETUP_RE = /\bsetup((?:\.[A-Za-z_$][\w$]*|\[\s*["'][^"'\]]+["']\s*\])+)/g;
	var VAR_RE = /\$([A-Za-z_][\w]*)/g;

	function noop() {}
	function kindOf(url) {
		var path = url.replace(/[?#].*$/, '');
		for (var k in EXT) if (EXT[k].test(path)) return k;
		return null;
	}
	// The game folder as it was when boosted: every real file, and the lighter copies made.
	var gameData = window.__gbData || {};
	var LIGHT = gameData.light || {};
	// Tells the Turbo Engine the game is open. Closing the page cuts this, and the engine
	// then clears the game from RAM. If the game wasn't started through it, nothing happens.
	(function connect(tries) {
		if (!gameData.port) return;
		var link;
		try { link = new WebSocket('ws://127.0.0.1:' + gameData.port); } catch (e) { return; }
		window.__gbEngineLink = link;
		link.onopen = function () {
			tries = 0;
			if (gameData.id) link.send('id:' + gameData.id); // the engine counts only its own game's pages
			link.send(String(settings.ramGB));
		};
		link.onclose = function () { if (tries > 0) setTimeout(function () { connect(tries - 1); }, 1000); };
	})(5);
	var gameFiles = null, gameDir = '', folderOf = null;
	function decodedUrl(url) {
		var plain = url.replace(/[?#].*$/, '');
		try { plain = decodeURIComponent(plain); } catch (e) {}
		return plain;
	}
	function urlPath(path) {
		return encodeURI(path).replace(/[?#,]/g, encodeURIComponent);
	}
	// Reads the file list on first use. folderOf: file name -> its folder, or null if several share the name.
	function loadFileList() {
		gameFiles = new Set();
		folderOf = new Map();
		gameDir = decodedUrl(document.baseURI).replace(/[^\/]*$/, '');
		(gameData.files || []).forEach(function (rel) {
			var low = rel.toLowerCase(), cut = rel.lastIndexOf('/') + 1, name = low.slice(cut);
			gameFiles.add(low);
			folderOf.set(name, folderOf.has(name) ? null : rel.slice(0, cut));
		});
		gameData.files = [''];
	}
	function hasFileList() { return !!(gameFiles || (gameData.files && gameData.files.length)) && /^file:/i.test(document.baseURI); }
	// The path of a url inside the game folder, or null.
	function gamePath(url) {
		if (!gameFiles) loadFileList();
		var full = decodedUrl(url);
		return full.slice(0, gameDir.length).toLowerCase() === gameDir.toLowerCase() ? full.slice(gameDir.length) : null;
	}
	function resolvePath(path) {
		var url = toAbs(path);
		if (!url || !hasFileList() || !/^file:/i.test(url)) return url;
		var rel = gamePath(url);
		if (rel !== null && gameFiles.has(rel.toLowerCase())) return url;
		// Stories often name a file without its folder and let a script add it.
		// Keep the name as written: the game asks for it with the same letters.
		var name = decodedUrl(url).split('/').pop(), folder = folderOf.get(name.toLowerCase());
		return folder == null ? null : toAbs(urlPath(folder + name));
	}
	// The lighter copy of an oversized picture: { url, width, full }, or null.
	function lightCopy(url) {
		if (!settings.smooth || !gameData.lightDir || !/^file:/i.test(url)) return null;
		var rel = gamePath(url), size = rel !== null && LIGHT[rel.toLowerCase()];
		return size ? { url: toAbs(urlPath(gameData.lightDir + '/' + rel)), width: size[2], height: Math.round(size[1] * size[2] / size[0]), full: size[0] } : null;
	}
	function toAbs(path) {
		if (!path || /^(data|blob|javascript):/i.test(path) || path.indexOf('$') !== -1) return null;
		try { return new URL(path, document.baseURI).href; } catch (e) { return null; }
	}

	/* ---------- story index ---------- */

	var passages = new Map();
	var widgets = new Map();
	var expandCache = new Map();
	var literalCache = new Map();

	// Runs during game start-up, so it only keeps references to the passage nodes.
	// Text is read on first use, and the nodes stay valid if the engine removes them.
	var twine1 = false, widgetNodes = [];
	function indexStory() {
		if (passages.size) return;
		var nodes = document.querySelectorAll('tw-storydata tw-passagedata');
		var nameAttr = 'name';
		twine1 = !nodes.length;
		if (twine1) {
			nodes = document.querySelectorAll('#store-area [tiddler], #storeArea [tiddler]');
			nameAttr = 'tiddler';
		}
		for (var i = 0; i < nodes.length; i++) {
			passages.set(nodes[i].getAttribute(nameAttr), nodes[i]);
			if (/(^|\s)widget(\s|$)/.test(nodes[i].getAttribute('tags') || '')) widgetNodes.push(nodes[i]);
		}
		// Harlowe removes its story data on boot but keeps the passages in its API.
		var api = harloweApi();
		if (!nodes.length && api && api.PASSAGES && api.PASSAGES.forEach) {
			api.PASSAGES.forEach(function (passage, name) { passages.set(name, passage); });
		}
	}
	function harloweApi() {
		return (window.Harlowe && window.Harlowe.API_ACCESS) || null;
	}
	indexStory();

	function nodeText(node) {
		if (typeof node.get === 'function') return node.get('source') || '';
		var text = node.textContent || '';
		if (!twine1) return text;
		return text.replace(/\\[nts]/g, function (c) {
			return c === '\\n' ? '\n' : c === '\\t' ? '\t' : '\\';
		});
	}
	function passageText(name) {
		var node = passages.get(name);
		return node ? nodeText(node) : null;
	}
	function indexWidgets() {
		for (var i = 0; i < widgetNodes.length; i++) {
			var text = nodeText(widgetNodes[i]);
			var re = /<<widget\s+["']([^"']+)["'][^>]*>>([\s\S]*?)<<\/widget>>/g, m;
			while ((m = re.exec(text))) widgets.set(m[1], m[2]);
		}
		widgetNodes = [];
	}

	function sugarCube() { return window.SugarCube || null; }
	function setupObj() {
		var sc = sugarCube();
		return (sc && sc.setup) || window.setup || null;
	}
	function storyVariables() {
		var sc = sugarCube();
		return (sc && sc.State && sc.State.variables) || null;
	}
	function currentPassage() {
		var sc = sugarCube();
		if (sc && sc.State && sc.State.passage) return sc.State.passage;
		var api = harloweApi();
		if (api && api.STATE && typeof api.STATE.passage === 'string') return api.STATE.passage;
		var el = document.querySelector('#passages > .passage[data-passage], tw-passage[name]');
		return el ? (el.getAttribute('data-passage') || el.getAttribute('name')) : null;
	}

	// Passage text plus the widgets and included passages it uses.
	function expandedText(name) {
		if (expandCache.has(name)) return expandCache.get(name);
		indexWidgets();
		if (expandCache.size >= 300) expandCache.clear(); // the ring walk touches many passages
		var parts = [], seen = new Set(), total = 0;
		(function walk(text, depth) {
			if (text == null || total > LIMITS.expandChars) return;
			parts.push(text);
			total += text.length;
			if (depth >= 3) return;
			var m;
			MACRO_RE.lastIndex = 0;
			while ((m = MACRO_RE.exec(text))) {
				var w = m[1];
				if (widgets.has(w) && !seen.has('w:' + w)) {
					seen.add('w:' + w);
					walk(widgets.get(w), depth + 1);
				}
			}
			INCLUDE_RE.lastIndex = 0;
			while ((m = INCLUDE_RE.exec(text))) {
				var p = m[1] || m[2];
				if (passages.has(p) && !seen.has('p:' + p)) {
					seen.add('p:' + p);
					walk(passageText(p), depth + 1);
				}
			}
		})(passageText(name), 0);
		var result = parts.join('\n');
		expandCache.set(name, result);
		return result;
	}

	function parseLink(raw) {
		var inner = raw.split('][')[0], label = inner, target = inner, i;
		if ((i = inner.lastIndexOf('|')) !== -1) { label = inner.slice(0, i); target = inner.slice(i + 1); }
		else if ((i = inner.lastIndexOf('->')) !== -1) { label = inner.slice(0, i); target = inner.slice(i + 2); }
		else if ((i = inner.indexOf('<-')) !== -1) { target = inner.slice(0, i); label = inner.slice(i + 2); }
		return { label: label.trim(), target: target.trim() };
	}

	function linkTargets(text, out) {
		var m;
		LINK_RE.lastIndex = 0;
		while ((m = LINK_RE.exec(text))) {
			var target = parseLink(m[1]).target;
			if (passages.has(target)) out.add(target);
		}
		STR_RE.lastIndex = 0;
		while ((m = STR_RE.exec(text))) {
			var s = m[1] != null ? m[1] : m[2];
			if (passages.has(s)) out.add(s);
		}
		return out;
	}

	function collectStrings(value, out, limit) {
		var seen = new Set();
		(function walk(v, depth) {
			if (out.length >= limit || v == null) return;
			if (typeof v === 'string') { matchMedia(v, out); return; }
			if (typeof v !== 'object' || depth > 4 || seen.has(v)) return;
			seen.add(v);
			if (Array.isArray(v)) { for (var i = 0; i < v.length && out.length < limit; i++) walk(v[i], depth + 1); return; }
			if (Object.getPrototypeOf(v) !== Object.prototype && Object.getPrototypeOf(v) !== null) return;
			for (var k in v) { if (out.length >= limit) break; walk(v[k], depth + 1); }
		})(value, 0);
		return out;
	}
	function matchMedia(text, out) {
		var m;
		MEDIA_RE.lastIndex = 0;
		while ((m = MEDIA_RE.exec(text))) out.push(m[0]);
		return out;
	}
	function resolveSetup(path) {
		var obj = setupObj();
		if (!obj) return undefined;
		var keys = [], m, re = /\.([A-Za-z_$][\w$]*)|\[\s*["']([^"'\]]+)["']\s*\]/g;
		while ((m = re.exec(path))) keys.push(m[1] || m[2]);
		for (var i = 0; i < keys.length; i++) {
			var next;
			try { next = obj[keys[i]]; } catch (e) { break; }
			if (next == null || typeof next === 'function') break;
			obj = next;
		}
		return obj === setupObj() ? undefined : obj;
	}

	// Media a passage can show: literal paths first, then setup lists it picks from.
	function assetsFor(name) {
		var text = expandedText(name);
		var urls = literalCache.get(name);
		if (!urls) {
			urls = matchMedia(text, []);
			literalCache.set(name, urls);
		}
		var refs = [], m, seen = new Set();
		SETUP_RE.lastIndex = 0;
		while ((m = SETUP_RE.exec(text))) {
			if (seen.has(m[1])) continue;
			seen.add(m[1]);
			var value = resolveSetup(m[1]);
			if (value !== undefined) collectStrings(value, refs, refs.length + LIMITS.perSetupRef);
		}
		// Story variables often already hold the media the next passage shows.
		var vars = storyVariables();
		if (vars) {
			VAR_RE.lastIndex = 0;
			while ((m = VAR_RE.exec(text))) {
				if (seen.has('$' + m[1])) continue;
				seen.add('$' + m[1]);
				if (m[1] in vars) collectStrings(vars[m[1]], refs, refs.length + LIMITS.perSetupRef);
			}
		}
		tableStrings(name).forEach(function (text) { matchMedia(text, refs); });
		return urls.concat(refs);
	}

	/* ---------- games that move by script: data tables and remembered routes ---------- */

	// Script-driven games keep an object per passage somewhere in their globals, such as
	// data.scenes.list[passage]. Any plain object keyed mostly by passage names counts.
	var tables = null;
	function isPlain(v) {
		if (!v || typeof v !== 'object') return false;
		var proto = Object.getPrototypeOf(v);
		return proto === Object.prototype || proto === null;
	}
	function findTables() {
		tables = [];
		var seen = new Set(), budget = 4000;
		function look(v, depth) {
			if (!isPlain(v) || seen.has(v) || --budget < 0) return;
			seen.add(v);
			var keys = Object.keys(v), hits = 0, tried = Math.min(keys.length, 200);
			for (var i = 0; i < tried; i++) if (passages.has(keys[i])) hits++;
			if (hits >= 5 && hits * 2 >= tried) { tables.push(v); return; }
			if (depth < 3 && keys.length <= 300) for (var j = 0; j < keys.length; j++) {
				var d = Object.getOwnPropertyDescriptor(v, keys[j]);
				if (d && 'value' in d) look(d.value, depth + 1); // never run a getter
			}
		}
		Object.keys(window).forEach(function (name) {
			if (name.slice(0, 4) === '__gb') return;
			var d = Object.getOwnPropertyDescriptor(window, name);
			if (d && 'value' in d) look(d.value, 0);
		});
		look(setupObj(), 0);
	}
	// Plain text of the records kept about a passage, for the link and media searches.
	function tableStrings(name) {
		if (!tables) return [];
		var out = [], seen = new Set();
		function walk(v, depth) {
			if (out.length >= 200) return;
			if (typeof v === 'string') { if (v.length < 300) out.push(v); return; }
			if (!v || typeof v !== 'object' || depth > 5 || seen.has(v)) return;
			seen.add(v);
			if (Array.isArray(v)) v.forEach(function (x) { walk(x, depth + 1); });
			else if (isPlain(v)) Object.keys(v).forEach(function (k) { walk(v[k], depth + 1); });
		}
		tables.forEach(function (t) {
			if (Object.prototype.hasOwnProperty.call(t, name)) walk(t[name], 0);
		});
		return out;
	}

	var ROUTES_KEY = 'htmlGameBooster.routes.' + (gameData.id || location.pathname);
	var routes = {}, routesTimer = 0;
	try {
		var storedRoutes = JSON.parse(localStorage.getItem(ROUTES_KEY) || 'null');
		if (isPlain(storedRoutes)) routes = storedRoutes;
	} catch (e) {}
	function routesFrom(name) {
		var list = Object.prototype.hasOwnProperty.call(routes, name) && routes[name];
		return Array.isArray(list) ? list.filter(function (n) { return passages.has(n); }) : [];
	}
	function rememberRoute(from, to) {
		if (!from || !to || from === to || !passages.has(from) || !passages.has(to)) return;
		var list = routesFrom(from).filter(function (n) { return n !== to; });
		list.unshift(to);
		delete routes[from]; // put back last, so the oldest passages are dropped first
		routes[from] = list.slice(0, LIMITS.routes.perPassage);
		var names = Object.keys(routes);
		for (var i = 0; i < names.length - LIMITS.routes.passages; i++) delete routes[names[i]];
		clearTimeout(routesTimer);
		routesTimer = setTimeout(function () {
			try { localStorage.setItem(ROUTES_KEY, JSON.stringify(routes)); } catch (e) {}
		}, 1500);
	}

	/* ---------- loading ---------- */

	var images = new Map();   // url -> Image (LRU)
	var imageBytes = 0;       // estimated decoded size of everything in `images`
	var videos = new Map();   // url -> <video> (LRU)
	var audios = new Map();   // url -> <audio> (LRU)
	var warmed = new Set();   // urls read at least once this session
	var inflight = new Map(); // url -> true when it is a far (file-only) load
	var active = { video: 0, image: 0, audio: 0 };
	var activeFar = 0;
	var activeNearFiles = 0;  // near images and sounds being read; far loads wait for these
	var queue = [];
	var holdVideos = new Set();
	var stats = { swaps: 0, scans: 0, failed: 0, turns: 0, lighter: 0, tidied: 0 };

	// Games may replace window.Image, or its src, with versions that behave differently.
	function newImage() { return document.createElement('img'); }
	function srcOf(img) { return toAbs(img.getAttribute('src')); }

	function touch(map, url) {
		var v = map.get(url);
		map.delete(url);
		map.set(url, v);
	}
	function releaseMedia(el) {
		try { el.removeAttribute('src'); el.load(); } catch (e) {}
	}
	function trim(map, max, protect, release) {
		if (map.size <= max) return;
		var it = map.keys(), k;
		while (map.size > max && !(k = it.next()).done) {
			if (inflight.has(k) || (protect && protect.has(k))) continue;
			if (release) release(map.get(k));
			map.delete(k);
		}
	}

	function trimImages() {
		if (imageBytes <= LIMITS.imageBytes) return;
		var it = images.keys(), k;
		while (imageBytes > LIMITS.imageBytes && !(k = it.next()).done) {
			if (inflight.has(k)) continue;
			imageBytes -= images.get(k).__gbBytes || 0;
			images.delete(k);
		}
	}

	function inDocumentUrls() {
		var set = new Set(), els = document.querySelectorAll('img[src], video[src], audio[src], source[src]');
		for (var i = 0; i < els.length; i++) set.add(els[i].src);
		return set;
	}

	// entries: { path, ring }, nearest first. Replaces the queue, so loading follows the player.
	function plan(entries) {
		var present = inDocumentUrls(), seen = new Set();
		var counts = { near: { video: 0, image: 0, audio: 0 }, far: { video: 0, image: 0, audio: 0 } };
		var next = [], pictures = [];
		holdVideos = new Set();
		for (var i = 0; i < entries.length; i++) {
			var url = resolvePath(entries[i].path);
			if (!url || seen.has(url)) continue;
			seen.add(url);
			var kind = kindOf(url);
			if (!kind) continue;
			var far = entries[i].ring >= 2, level = far ? 'far' : 'near';
			if (counts[level][kind] >= LIMITS[level][kind]) continue;
			counts[level][kind]++;
			if (!far && kind === 'video' && holdVideos.size < LIMITS.videoPool) holdVideos.add(url);
			if (!far && kind === 'image') pictures.push(url);
			if (present.has(url)) continue;
			var pool = kind === 'image' ? images : kind === 'video' ? videos : audios;
			if (pool.has(url)) { touch(pool, url); continue; }
			if (far && warmed.has(url)) continue;
			if (kind === 'video' && !far && !holdVideos.has(url) && warmed.has(url)) continue;
			if (inflight.has(url) && (far || !inflight.get(url))) continue; // a far load still upgrades once it ends
			next.push({ url: url, kind: kind, far: far });
		}
		trim(videos, LIMITS.videoPool, holdVideos, releaseMedia); // let go of clips the player has moved away from
		queue = next;
		upcoming = pictures.filter(function (u) { return !present.has(u); });
		pump();
		drawAheadLater();
	}

	function pump() {
		for (var i = 0; i < queue.length; i++) {
			var item = queue[i];
			if (inflight.has(item.url)) continue;
			if (item.far) {
				if (activeFar >= LIMITS.farConcurrency || activeNearFiles > 0) continue;
			} else if (active[item.kind] >= LIMITS.concurrency[item.kind]) continue;
			queue.splice(i--, 1);
			if (item.far) loadFar(item);
			else load(item);
		}
	}

	// Lower detail for distant rings: read the file so it is in RAM, keep nothing decoded.
	function loadFar(item) {
		var url = item.url, kind = item.kind;
		var el = kind === 'image' ? newImage() : document.createElement(kind);
		inflight.set(url, true);
		activeFar++;
		if (kind !== 'image') { el.preload = 'metadata'; el.muted = true; }
		finishLater(el, [kind === 'image' ? 'load' : 'loadedmetadata'], function (ok) {
			inflight.delete(url);
			activeFar--;
			warmed.add(url);
			if (!ok) stats.failed++;
			if (kind === 'image') el.removeAttribute('src');
			else releaseMedia(el);
			updatePanel();
			pump();
		});
		var copy = kind === 'image' && lightCopy(url);
		el.src = copy ? copy.url : url;
		if (kind !== 'image') el.load();
	}

	function finishLater(el, events, cb) {
		var done = false, timer;
		function finish(ok) {
			if (done) return;
			done = true;
			clearTimeout(timer);
			for (var i = 0; i < events.length; i++) el.removeEventListener(events[i], onOk);
			el.removeEventListener('error', onErr);
			cb(ok);
		}
		function onOk() { finish(true); }
		function onErr() { finish(false); }
		for (var i = 0; i < events.length; i++) el.addEventListener(events[i], onOk);
		el.addEventListener('error', onErr);
		timer = setTimeout(function () { finish(true); }, LIMITS.timeout);
	}

	function load(item) {
		var url = item.url, kind = item.kind;
		inflight.set(url, false);
		active[kind]++;
		if (kind !== 'video') activeNearFiles++;
		function done(ok) {
			inflight.delete(url);
			active[kind]--;
			if (kind !== 'video') activeNearFiles--;
			warmed.add(url);
			if (!ok) stats.failed++;
			if (kind === 'video') {
				if (!ok || !holdVideos.has(url)) { if (videos.get(url) && !videos.get(url).isConnected) releaseMedia(videos.get(url)); videos.delete(url); }
				trim(videos, LIMITS.videoPool, holdVideos, releaseMedia);
			} else if (kind === 'image') {
				var loaded = images.get(url);
				if (!ok) images.delete(url);
				else if (loaded) {
					loaded.__gbBytes = loaded.naturalWidth * loaded.naturalHeight * 4;
					imageBytes += loaded.__gbBytes;
				}
				trimImages();
			} else {
				if (!ok) audios.delete(url);
				trim(audios, LIMITS.audioPool, null, releaseMedia);
			}
			updatePanel();
			pump();
		}

		if (kind === 'image') {
			var img = newImage();
			img.decoding = 'async';
			images.set(url, img);
			// Only read it here. Unpacking is done by drawAhead, at the size it will be shown.
			finishLater(img, ['load'], function (ok) { done(ok); drawAheadLater(); });
			var light = lightCopy(url);
			img.src = light ? light.url : url;
		} else {
			var el = document.createElement(kind);
			el.preload = 'auto';
			el.muted = true;
			if (kind === 'video') { el.playsInline = true; videos.set(url, el); }
			else audios.set(url, el);
			finishLater(el, ['canplaythrough'], done);
			el.src = url;
			el.load();
		}
	}

	/* ---------- big pictures without freezes ---------- */

	// The browser unpacks a picture when it first draws it, at the size it is drawn, and the
	// game stands still meanwhile: hundreds of ms for a big background. So the next passages'
	// big pictures are drawn early in a 2 px corner nobody sees, which keeps them unpacked.
	// They live in a shadow root, so the game's own searches of the page never find them.
	var upcoming = [], stage = null, drawn = new Map(), shownSize = new Map(), drawTimer = 0;
	function drawAheadLater() {
		if (!drawTimer) drawTimer = setTimeout(function () { drawTimer = 0; idleLater(drawAhead); }, 60);
	}
	function drawAhead() {
		if (!stage) {
			if (!document.body || !document.body.attachShadow) return;
			var host = document.createElement('div');
			host.id = 'gb-stage';
			host.setAttribute('aria-hidden', 'true');
			host.style.cssText = 'position:fixed!important;left:0;top:0;width:2px;height:2px;overflow:hidden;opacity:.01;pointer-events:none;z-index:2147483000;contain:strict';
			document.body.appendChild(host);
			stage = host.attachShadow({ mode: 'closed' });
		}
		var wanted = new Set(), bytes = 0, add = null, limit = LIMITS.drawAhead;
		if (settings.enabled && settings.smooth) {
			for (var i = 0; i < upcoming.length && wanted.size < limit.count; i++) {
				var url = upcoming[i], img = images.get(url);
				if (!img || inflight.has(url) || !img.naturalWidth) continue;
				var pixels = img.naturalWidth * img.naturalHeight;
				if (pixels < limit.minPixels || bytes + pixels * 4 > limit.bytes) continue;
				bytes += pixels * 4;
				wanted.add(url);
				if (!add && !drawn.has(url)) add = url;
			}
		}
		drawn.forEach(function (el, url) { if (!wanted.has(url)) { el.remove(); drawn.delete(url); } });
		if (!add) return;
		// One at a time, so unpacking them never piles up.
		var source = images.get(add), el = newImage(), size = shownSize.get(add);
		if (!size) {
			var scale = Math.max(innerWidth / source.naturalWidth, innerHeight / source.naturalHeight);
			size = [source.naturalWidth * scale, source.naturalHeight * scale];
		}
		el.decoding = 'async';
		el.style.cssText = 'position:absolute;left:0;top:0;max-width:none;width:' + size[0] + 'px;height:' + size[1] + 'px';
		el.src = srcOf(source);
		drawn.set(add, el);
		stage.appendChild(el);
		drawAheadLater();
	}
	// Remember how large each big picture is shown, so next time it's drawn ahead at that size.
	function noteSizes() {
		var all = document.images;
		for (var i = 0; i < all.length; i++) {
			if (all[i].naturalWidth * all[i].naturalHeight < LIMITS.drawAhead.minPixels) continue;
			if (all[i].offsetWidth > 1 && all[i].offsetHeight > 1) shownSize.set(srcOf(all[i]), [all[i].offsetWidth, all[i].offsetHeight]);
		}
	}
	// Runs before the picture is first drawn. The src stays as the game wrote it, and the
	// sizes value makes the copy report the original's dimensions, so layouts don't change.
	function lighten(img) {
		if (!settings.smooth) return;
		var src = srcOf(img);
		if (img.__gbLight) {
			if (img.__gbLight === src) return;
			dropCopy(img); // the game changed the picture
		}
		if (!src || img.hasAttribute('srcset') || (img.parentNode && img.parentNode.tagName === 'PICTURE')) return;
		if (!img.hasAttribute('decoding')) img.decoding = 'async';
		var copy = lightCopy(src);
		if (!copy) return;
		img.__gbLight = src;
		img.sizes = copy.full + 'px';
		img.srcset = copy.url + ' ' + copy.width + 'w';
		stats.lighter++;
		img.addEventListener('error', function () { // copy missing: back to the original
			if (img.__gbLight !== src) return;
			delete LIGHT[(gamePath(src) || '').toLowerCase()];
			dropCopy(img);
		}, { once: true });
	}
	function dropCopy(img) {
		img.__gbLight = null;
		img.removeAttribute('srcset');
		img.removeAttribute('sizes');
	}
	function lightenIn(node) {
		if (node.nodeType !== 1) return;
		if (node.tagName === 'IMG') lighten(node);
		else if (node.getElementsByTagName) {
			var list = node.getElementsByTagName('img');
			for (var i = 0; i < list.length; i++) lighten(list[i]);
		}
	}

	/* ---------- instant video swap ---------- */

	// Games often start clips from script: an IntersectionObserver that calls play() when
	// the clip scrolls into view, listeners added to the element, or a saved reference
	// they use later. A swap must carry all of that over to the new element, or the clip
	// never starts. So remember who watches and listens to each video, and after a swap
	// send everything done to the old element on to the new one (old.__gbTo).
	// Nothing here may lead from an observer to its videos: a clip kept alive keeps the whole
	// screen it was on in memory. So disconnect() starts a new round instead of listing them.
	var watchers = new WeakMap();   // video -> Map of observer -> the round it was observed in
	var rounds = new WeakMap();     // observer -> how often it was disconnected
	function roundOf(obs) { return rounds.get(obs) || 0; }
	var listeners = new WeakMap();  // video -> list of [type, fn, options]
	function isVideo(el) { return !!el && el.nodeType === 1 && el.tagName === 'VIDEO'; }
	function liveVideo(el) { return el && el.__gbTo ? el.__gbTo : el; }
	function captureOf(options) { return !!(options && typeof options === 'object' ? options.capture : options); }
	function hookObserver(Ctor) {
		if (!Ctor || !Ctor.prototype) return;
		var P = Ctor.prototype, observe = P.observe, unobserve = P.unobserve, disconnect = P.disconnect;
		P.observe = function (el, options) {
			el = liveVideo(el);
			if (isVideo(el)) {
				if (!watchers.has(el)) watchers.set(el, new Map());
				watchers.get(el).set(this, roundOf(this));
			}
			return arguments.length > 1 ? observe.call(this, el, options) : observe.call(this, el);
		};
		P.unobserve = function (el) {
			el = liveVideo(el);
			if (watchers.has(el)) watchers.get(el).delete(this);
			return unobserve.call(this, el);
		};
		P.disconnect = function () {
			rounds.set(this, roundOf(this) + 1);
			return disconnect.apply(this, arguments);
		};
	}
	hookObserver(window.IntersectionObserver);
	hookObserver(window.ResizeObserver);

	var media = window.HTMLMediaElement && HTMLMediaElement.prototype;
	var nativeAdd = media && media.addEventListener, nativeRemove = media && media.removeEventListener;
	var nativePlay = media && media.play;
	if (media) {
		media.addEventListener = function (type, fn, options) {
			var target = liveVideo(this);
			if (isVideo(target) && fn) {
				if (!listeners.has(target)) listeners.set(target, []);
				listeners.get(target).push([type, fn, options]);
			}
			return nativeAdd.apply(target, arguments);
		};
		media.removeEventListener = function (type, fn, options) {
			var target = liveVideo(this), list = listeners.get(target);
			if (list) {
				for (var i = list.length - 1; i >= 0; i--) {
					if (list[i][0] === type && list[i][1] === fn && captureOf(list[i][2]) === captureOf(options)) { list.splice(i, 1); break; }
				}
			}
			return nativeRemove.apply(target, arguments);
		};
		// play() on a video that gets swapped right after is aborted when the old element
		// is emptied. Games often show a "click to play" prompt when play() fails, so the
		// promise they hold follows the new element instead.
		media.play = function () {
			var self = this;
			if (self.__gbTo) return self.__gbTo.play();
			self.__gbPlayed = true;
			var p = nativePlay.apply(self, arguments);
			if (!isVideo(self) || !p || typeof p.then !== 'function') return p;
			return p.then(undefined, function (err) {
				if (self.__gbTo && err && err.name === 'AbortError') return self.__gbTo.play();
				throw err;
			});
		};
		['pause', 'load', 'fastSeek', 'canPlayType', 'addTextTrack', 'captureStream', 'requestPictureInPicture'].forEach(function (k) {
			var native = media[k] || (window.HTMLVideoElement && HTMLVideoElement.prototype[k]);
			if (typeof native !== 'function') return;
			var owner = Object.prototype.hasOwnProperty.call(media, k) ? media : HTMLVideoElement.prototype;
			owner[k] = function () { return native.apply(liveVideo(this), arguments); };
		});
	}

	// Properties a game may read or set on a video it kept a reference to.
	var FORWARD = ['src', 'currentSrc', 'srcObject', 'currentTime', 'duration', 'paused', 'ended', 'seeking',
		'readyState', 'networkState', 'buffered', 'played', 'seekable', 'error', 'volume', 'muted', 'defaultMuted',
		'loop', 'autoplay', 'controls', 'controlsList', 'playbackRate', 'defaultPlaybackRate', 'preservesPitch',
		'preload', 'poster', 'videoWidth', 'videoHeight', 'width', 'height', 'playsInline', 'crossOrigin',
		'textTracks', 'audioTracks', 'videoTracks', 'disablePictureInPicture', 'disableRemotePlayback',
		'dataset', 'style', 'className', 'classList', 'title', 'hidden', 'id'];
	var FORWARD_CALLS = ['setAttribute', 'removeAttribute', 'getAttribute', 'hasAttribute', 'toggleAttribute',
		'requestFullscreen', 'scrollIntoView', 'focus', 'blur', 'click', 'getBoundingClientRect', 'dispatchEvent'];
	function findDescriptor(obj, key) {
		for (var o = obj; o; o = Object.getPrototypeOf(o)) {
			var d = Object.getOwnPropertyDescriptor(o, key);
			if (d) return d;
		}
		return null;
	}
	function forwardProperty(v, el, key) {
		var d = findDescriptor(el, key);
		if (!d) return;
		var spec = { configurable: true, enumerable: true, get: function () { return el[key]; } };
		if (d.set || d.writable) spec.set = function (value) { el[key] = value; };
		try { Object.defineProperty(v, key, spec); } catch (e) {}
	}

	// Move everything the page attached to the old video over to its replacement.
	function carryOver(v, el) {
		var w = watchers.get(v);
		if (w) w.forEach(function (round, obs) { if (round === roundOf(obs)) try { obs.unobserve(v); obs.observe(el); } catch (e) {} });
		var list = listeners.get(v);
		listeners.delete(v);
		if (list) list.forEach(function (l) { el.addEventListener(l[0], l[1], l[2]); });
		var handlers = [];
		for (var k in v) if (k.slice(0, 2) === 'on') handlers.push(k);
		handlers.forEach(function (k) {
			if (typeof v[k] === 'function' && el[k] == null) el[k] = v[k];
			v[k] = null;
			forwardProperty(v, el, k);
		});
		['loop', 'defaultMuted', 'playbackRate', 'defaultPlaybackRate'].forEach(function (k) {
			try { if (v[k] !== el[k]) el[k] = v[k]; } catch (e) {}
		});
		FORWARD.forEach(function (k) { forwardProperty(v, el, k); });
		FORWARD_CALLS.forEach(function (k) {
			if (typeof el[k] === 'function') v[k] = function () { return el[k].apply(el, arguments); };
		});
	}
	// The game's listeners must not see the old element being emptied (abort, emptied).
	function detachListeners(v) {
		var list = listeners.get(v);
		if (list) list.forEach(function (l) { nativeRemove.call(v, l[0], l[1], l[2]); });
	}

	function trySwap(v) {
		// The old element of an earlier swap put back in the page: show the new one there.
		if (v.__gbTo) {
			if (v.isConnected && !v.__gbTo.isConnected) v.replaceWith(v.__gbTo);
			return;
		}
		if (!settings.enabled || !settings.swap || v.__boosted) return;
		var sources = v.querySelectorAll('source');
		if (sources.length > 1 || (sources.length && v.hasAttribute('src'))) return;
		var url = toAbs(sources.length ? sources[0].getAttribute('src') : v.getAttribute('src'));
		var el = url && videos.get(url);
		if (!el || el === v || el.isConnected || el.error) return;
		for (var i = 0; i < v.attributes.length; i++) {
			var a = v.attributes[i];
			if (a.name !== 'src') el.setAttribute(a.name, a.value);
		}
		if (!v.hasAttribute('preload')) el.removeAttribute('preload');
		el.muted = v.muted;
		el.volume = v.volume;
		el.__boosted = true;
		el.__gbPlayed = v.__gbPlayed;
		videos.delete(url);
		var wasPlaying = !v.paused;
		v.replaceWith(el);
		detachListeners(v);
		releaseMedia(v);
		v.__gbTo = el;
		carryOver(v, el);
		if (el.autoplay || wasPlaying) { var p = el.play(); if (p && p.catch) p.catch(noop); }
		stats.swaps++;
	}

	function swapIn(node) {
		if (node.nodeType !== 1) return;
		if (node.tagName === 'VIDEO') trySwap(node);
		else if (node.getElementsByTagName) {
			var list = node.getElementsByTagName('video');
			for (var i = list.length - 1; i >= 0; i--) trySwap(list[i]);
		}
	}

	/* ---------- keep clips playing ---------- */

	// Some games show short clips without the loop setting, so they play once and freeze.
	// Muted clips are looped here, and started if nothing else does. Left alone: clips with
	// sound or controls, and clips whose end the game itself waits for.
	function handles(v, type) {
		var list = listeners.get(v);
		return typeof v['on' + type] === 'function' || !!(list && list.some(function (l) { return l[0] === type; }));
	}
	function mayKeepPlaying(v) {
		return settings.keepPlaying && isVideo(v) && v.isConnected && !v.controls && !handles(v, 'ended');
	}
	function onEnded(ev) {
		var v = ev.target;
		if (!mayKeepPlaying(v) || !v.muted) return;
		v.loop = true;
		var p = v.play(); // from the end, this starts over
		if (p && p.catch) p.catch(noop);
	}
	// A clip the game already started once is the game's to pause, so only untouched ones count.
	function startIdle(v) {
		if (!mayKeepPlaying(v) || !v.__gbInView || v.__gbPlayed || !v.paused || v.currentTime > 0) return;
		if (!(v.muted || v.hasAttribute('muted')) || handles(v, 'click')) return;
		v.muted = true;
		var p = v.play();
		if (p && p.catch) p.catch(noop);
	}
	var clipWatcher = window.IntersectionObserver ? new IntersectionObserver(function (entries) {
		entries.forEach(function (entry) {
			var v = entry.target;
			v.__gbInView = entry.isIntersecting;
			if (entry.isIntersecting) setTimeout(startIdle, 700, v); // the game gets to start it first
		});
	}, { threshold: 0.5 }) : null;
	function watchClips(node) {
		if (!clipWatcher || node.nodeType !== 1) return;
		if (node.tagName === 'VIDEO') clipWatcher.observe(node);
		else if (node.getElementsByTagName) {
			var list = node.getElementsByTagName('video');
			for (var i = 0; i < list.length; i++) clipWatcher.observe(list[i]);
		}
	}

	/* ---------- cleaning up after old screens ---------- */

	// Many games add a handler to the whole page each time a screen opens and never remove it.
	// Each one keeps its old screen in memory, and old mouse handlers all run on every move, so
	// the game gets slower the longer it's played. When the same line of code adds the same
	// handler again on a later turn, the ones from earlier turns are removed.
	var turn = 0, handlersBy = new Map(); // code and place -> { turn, list of [fn, options] }
	function turnKey() { return turn + '|' + currentPassage(); }
	function tidyHandlers(target, name) {
		var add = target.addEventListener, remove = target.removeEventListener;
		target.addEventListener = function (type, fn, options) {
			if (settings.tidy && typeof fn === 'function') {
				try { dropOld(type, fn, options, new Error().stack); } catch (e) {}
			}
			return add.apply(this || target, arguments);
		};
		function dropOld(type, fn, options, stack) {
			if (options && typeof options === 'object' && (options.once || options.signal)) return;
			var code = Function.prototype.toString.call(fn);
			// These look the same whatever they do, so they can't be told apart.
			if (/\[native code\]|event\.triggered/.test(code)) return;
			var place = String(stack).split('\n').filter(function (l) { return /:\d+/.test(l); }).slice(1, 4).join('\n');
			if (!place) return;
			var key = [name, type, captureOf(options), place, code].join('\n'), now = turnKey(), entry = handlersBy.get(key);
			if (entry && entry.turn !== now) {
				entry.list.forEach(function (h) { if (h[0] !== fn) { remove.call(target, type, h[0], h[1]); stats.tidied++; } });
				entry = null;
			}
			if (!entry) handlersBy.set(key, entry = { turn: now, list: [] });
			entry.list.push([fn, options]);
		}
	}
	tidyHandlers(window, 'window');
	tidyHandlers(document, 'document');

	/* ---------- scanning ---------- */

	function domTargets(out) {
		var els = document.querySelectorAll('[data-passage], [passage-name]');
		for (var i = 0; i < els.length; i++) {
			var name = els[i].getAttribute('data-passage') || els[i].getAttribute('passage-name');
			if (passages.has(name)) out.add(name);
		}
		return out;
	}

	/* ---------- load radius: rings of passages around the player ---------- */

	var linkCache = new Map();    // passage -> passages it links to
	var center = null;            // the player's position
	var facing = null;            // the passage the player is pointing at, if any
	var walkId = 0;               // bumped when the player moves, which cancels an unfinished walk
	var ringSizes = [];

	function neighbours(name) {
		var list = linkCache.get(name);
		if (!list) {
			var found = linkTargets(expandedText(name), new Set());
			tableStrings(name).forEach(function (text) { if (passages.has(text)) found.add(text); });
			found.delete(name);
			list = Array.from(found);
			linkCache.set(name, list);
		}
		return list;
	}
	function addAssets(entries, name, ring) {
		var media = assetsFor(name);
		for (var i = 0; i < media.length; i++) entries.push({ path: media[i], ring: ring });
	}
	// The way the player faces goes first in its ring, so it wins the limits and the queue.
	function facingFirst(names) {
		var i = names.indexOf(facing);
		if (i > 0) { names.splice(i, 1); names.unshift(facing); }
		return names;
	}

	// Pending media holds back the page's load event, which game engines can wait on to
	// start. So loading begins only once the page has loaded, or after a few seconds.
	var bootDone = false;
	function waitForBoot() {
		function ready() {
			if (bootDone) return;
			bootDone = true;
			requestScan(true);
		}
		if (document.readyState === 'complete') bootDone = true;
		else {
			window.addEventListener('load', ready);
			setTimeout(ready, LIMITS.bootWait);
		}
	}

	function scan() {
		if (!settings.enabled || !bootDone) return;
		indexStory();
		if (!passages.size) return;
		var cur = currentPassage();
		if (!tables) { findTables(); if (tables.length) linkCache.clear(); }
		if (cur !== center) { rememberRoute(center, cur); center = cur; facing = null; }
		var id = ++walkId, entries = [], seen = new Set();
		var first = domTargets(new Set());
		if (cur && passages.has(cur)) {
			seen.add(cur);
			addAssets(entries, cur, 0); // media revealed in place by links on this passage
			// Where the player went from here before comes first: it's the likeliest way on.
			var known = routesFrom(cur);
			known.forEach(function (name) { first.delete(name); });
			first = new Set(known.concat(Array.from(first)));
			neighbours(cur).forEach(function (name) { first.add(name); });
			first.delete(cur);
		}
		var ring = facingFirst(Array.from(first)).slice(0, LIMITS.ringPassages[1]);
		ring.forEach(function (name) { seen.add(name); addAssets(entries, name, 1); });
		ringSizes = [ring.length];
		stats.scans++;
		plan(entries);
		updatePanel();
		if (LIMITS.radius >= 2 && ring.length) walkRing(id, entries, seen, ring, 2);
	}

	// Finds the next ring in small idle slices, then hands the longer list to the queue.
	function walkRing(id, entries, seen, frontier, depth) {
		var limit = LIMITS.ringPassages[depth] || 0, nextRing = [], at = 0, added = 0;
		function step(idle) {
			if (id !== walkId || !settings.enabled) return;
			var until = performance.now() + LIMITS.sliceMs;
			do {
				if (at < frontier.length && nextRing.length < limit) {
					var links = neighbours(frontier[at++]);
					for (var i = 0; i < links.length && nextRing.length < limit; i++) {
						if (!seen.has(links[i])) { seen.add(links[i]); nextRing.push(links[i]); }
					}
				} else if (added < nextRing.length) {
					addAssets(entries, nextRing[added++], depth);
				} else {
					ringSizes[depth - 1] = nextRing.length;
					plan(entries);
					updatePanel();
					if (depth < LIMITS.radius && nextRing.length) walkRing(id, entries, seen, nextRing, depth + 1);
					return;
				}
			} while (performance.now() < until && !(idle && idle.timeRemaining && idle.timeRemaining() <= 0));
			idleLater(step);
		}
		idleLater(step);
	}
	function idleLater(fn) {
		if (window.requestIdleCallback) requestIdleCallback(fn, { timeout: 500 });
		else setTimeout(fn, 30);
	}

	/* ---------- the way the player is facing: the link under the pointer ---------- */

	var labelsFor = null, labels = new Map(), hoverTimer = 0;

	function linkLabels() {
		if (labelsFor === center) return labels;
		labelsFor = center;
		labels = new Map();
		if (!center || !passages.has(center)) return labels;
		var text = expandedText(center), m;
		LINK_RE.lastIndex = 0;
		while ((m = LINK_RE.exec(text))) {
			var link = parseLink(m[1]);
			labels.set(link.label.toLowerCase(), link.target);
		}
		LABELLED_RE.lastIndex = 0;
		while ((m = LABELLED_RE.exec(text))) labels.set(m[1].trim().toLowerCase(), m[2].trim());
		return labels;
	}
	function pointedPassage(target) {
		if (!target.closest) return null;
		var el = target.closest('[data-passage], [passage-name]');
		if (el) return el.getAttribute('data-passage') || el.getAttribute('passage-name');
		// Harlowe links name no destination, so match the link's text against the passage source.
		el = target.closest('tw-link, tw-enchantment, a, button, .link-internal');
		return el ? linkLabels().get((el.textContent || '').trim().toLowerCase()) || null : null;
	}
	function onPoint(ev) {
		if (!settings.enabled) return;
		var name = pointedPassage(ev.target);
		clearTimeout(hoverTimer);
		if (!name || name === facing || !passages.has(name)) return;
		hoverTimer = setTimeout(function () {
			facing = name;
			stats.turns++;
			scan();
		}, LIMITS.hoverDelay);
	}

	var scanTimer = 0, lastKey = '', forceScan = false;
	function requestScan(force) {
		forceScan = forceScan || !!force;
		if (scanTimer) return;
		scanTimer = setTimeout(function () {
			scanTimer = 0;
			var key = currentPassage() + '|' + document.querySelectorAll('[data-passage], [passage-name]').length;
			var forced = forceScan;
			forceScan = false;
			if (!forced && key === lastKey) return;
			lastKey = key;
			(window.requestIdleCallback || setTimeout)(function () { noteSizes(); scan(); }, { timeout: 300 });
		}, 120);
	}

	/* ---------- panel ---------- */

	var panel, button;
	function countReady() {
		var n = 0;
		videos.forEach(function (el) { if (el.readyState >= 3) n++; });
		return n;
	}
	function updatePanel() {
		if (!panel || panel.hidden) return;
		panel.querySelector('[data-stat]').textContent =
			'Images cached: ' + images.size + ' (' + (imageBytes / 1073741824).toFixed(2) + ' / ' + settings.ramGB + ' GB)' +
			'\nVideos ready: ' + countReady() + ' / ' + videos.size +
			'\nFiles warmed: ' + warmed.size +
			'\nPassages in range: ' + (ringSizes.join(' + ') || '0') + (facing ? '  (facing a link)' : '') +
			'\nInstant swaps: ' + stats.swaps +
			'\nPictures drawn ahead: ' + drawn.size + '   Lighter: ' + stats.lighter +
			'\nLeftovers removed: ' + stats.tidied +
			'\nQueued: ' + queue.length + '   Loading: ' + inflight.size +
			(stats.failed ? '\nMissing/failed: ' + stats.failed : '');
	}
	function buildUi() {
		var css = document.createElement('style');
		css.textContent =
			'#gb-btn{position:fixed;left:6px;bottom:6px;z-index:2147483646;width:26px;height:26px;padding:0;border:1px solid #555;border-radius:50%;background:#222;color:#fc3;font:14px/24px sans-serif;opacity:.35;cursor:pointer}' +
			'#gb-btn:hover{opacity:1}#gb-btn.off{color:#888}' +
			'#gb-panel{position:fixed;left:6px;bottom:38px;z-index:2147483647;min-width:220px;padding:10px 12px;border:1px solid #555;border-radius:6px;background:#1b1b1b;color:#ddd;font:12px/1.5 sans-serif;box-shadow:0 4px 16px #0008}' +
			'#gb-panel b{color:#fc3}#gb-panel pre{margin:6px 0;font:12px/1.5 monospace;white-space:pre}#gb-panel label{display:block;cursor:pointer}' +
			'#gb-panel small{color:#888}';
		document.head.appendChild(css);
		button = document.createElement('button');
		button.id = 'gb-btn';
		button.type = 'button';
		button.title = 'HTML Game Booster (Alt+B)';
		button.textContent = '\u26A1';
		panel = document.createElement('div');
		panel.id = 'gb-panel';
		panel.hidden = true;
		panel.innerHTML =
			'<b>\u26A1 Game Booster</b><pre data-stat></pre>' +
			'<label><input type="checkbox" data-opt="enabled"> Preload ahead</label>' +
			'<label><input type="checkbox" data-opt="swap"> Instant video start</label>' +
			'<label><input type="checkbox" data-opt="keepPlaying"> Keep clips playing</label>' +
			'<label><input type="checkbox" data-opt="smooth"> Smooth big pictures</label>' +
			'<label><input type="checkbox" data-opt="tidy"> Clean up old screens</label>' +
			'<label><input type="checkbox" data-opt="button"> Show \u26A1 button</label>' +
			'<label>Load radius <select data-radius><option value="1">1 click</option><option value="2">2 clicks</option><option value="3">3 clicks</option></select></label>' +
			'<label>RAM limit <select data-ram><option value="2">2 GB</option><option value="4">4 GB</option><option value="8">8 GB</option></select></label>' +
			'<small>Alt+B toggles this panel</small>';
		var boxes = panel.querySelectorAll('[data-opt]');
		for (var i = 0; i < boxes.length; i++) {
			boxes[i].checked = settings[boxes[i].getAttribute('data-opt')];
			boxes[i].addEventListener('change', function (ev) {
				settings[ev.target.getAttribute('data-opt')] = ev.target.checked;
				saveSettings();
				applyUi();
				if (settings.enabled) requestScan(true);
			});
		}
		var radiusBox = panel.querySelector('[data-radius]');
		radiusBox.value = String(settings.radius);
		radiusBox.addEventListener('change', function () {
			settings.radius = LIMITS.radius = +radiusBox.value;
			saveSettings();
			requestScan(true);
		});
		var ramBox = panel.querySelector('[data-ram]');
		ramBox.value = String(settings.ramGB);
		ramBox.addEventListener('change', function () {
			settings.ramGB = +ramBox.value;
			LIMITS.imageBytes = settings.ramGB * 1073741824;
			trimImages();
			saveSettings();
			var link = window.__gbEngineLink;
			if (link && link.readyState === 1) link.send(String(settings.ramGB));
			updatePanel();
		});
		button.addEventListener('click', togglePanel);
		document.body.appendChild(button);
		document.body.appendChild(panel);
		applyUi();
	}
	function applyUi() {
		button.style.display = settings.button ? '' : 'none';
		button.classList.toggle('off', !settings.enabled);
	}
	function togglePanel() {
		panel.hidden = !panel.hidden;
		updatePanel();
	}

	/* ---------- wiring ---------- */

	function start() {
		indexStory();
		if (!passages.size) window.addEventListener('load', indexStory);
		buildUi();
		waitForBoot();
		new MutationObserver(function (records) {
			var changed = false;
			for (var i = 0; i < records.length; i++) {
				var added = records[i].addedNodes;
				if (records[i].type === 'attributes') { if (records[i].target.tagName === 'IMG') lighten(records[i].target); continue; }
				for (var j = 0; j < added.length; j++) { lightenIn(added[j]); swapIn(added[j]); watchClips(added[j]); }
				changed = true;
			}
			if (changed) requestScan(false);
		}).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['src'] });
		lightenIn(document.body);
		watchClips(document.body);
		document.addEventListener('ended', onEnded, true);
		if (window.jQuery) {
			jQuery(document).on(':passageinit', function () { turn++; });
			jQuery(document).on(':passagedisplay', function () { requestScan(true); });
		}
		document.addEventListener('pointerover', onPoint, true);
		document.addEventListener('focusin', onPoint, true);
		document.addEventListener('keydown', function (ev) {
			// Leave the key alone when the player is typing or the game already used it.
			var t = ev.target;
			if (ev.defaultPrevented || (t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName)))) return;
			if (ev.altKey && !ev.ctrlKey && !ev.metaKey && (ev.key === 'b' || ev.key === 'B')) {
				ev.preventDefault();
				if (!settings.button) { settings.button = true; saveSettings(); applyUi(); }
				togglePanel();
			}
		});
		setInterval(updatePanel, 1000);
		requestScan(true);
	}

	window.__gameBooster = { settings: settings, stats: stats, limits: LIMITS, scan: scan, passages: passages, images: images,
		rings: function () { return { sizes: ringSizes.slice(), facing: !!facing, queued: queue.length, far: queue.filter(function (q) { return q.far; }).length }; }, videos: videos, warmed: warmed, assetsFor: assetsFor,
		neighbours: neighbours, routes: function () { return routes; }, tables: function () { return tables ? tables.length : 0; }, drawn: drawn };
	if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start);
	else start();
})();
