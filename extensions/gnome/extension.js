import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

// The daemon destroys its window on hide and opens a new one on show, so this
// extension never shows, hides or minimizes it. It only adds what a Wayland
// client cannot do on GNOME (docs/design.md section 9).
const BUS_NAME = 'com.lonestack.askoala.Platform.Gnome';
const OBJECT_PATH = '/com/lonestack/askoala/Platform/Gnome';
const PROTOCOL_VERSION = 2;
const CAPABILITIES = [
    'launcher-supervisor-v1',
    'window-style-v1',
    'window-position-v1',
    'app-launch-v1',
    'clipboard-v1',
    'clipboard-image-v1',
    'paste-v1',
    'uri-open-v1',
    'selection-v1',
    'window-focus-v1',
];

// Password managers (KeePassXC, KDE) mark secrets with this target.
const SECRET_MIME_TYPE = 'x-kde-passwordManagerHint';
// Copies larger than this are not forwarded to the daemon.
const MAX_CLIPBOARD_BYTES = 1024 * 1024;
const MAX_CLIPBOARD_IMAGE_BYTES = 8 * 1024 * 1024;
const IMAGE_MIME_TYPES = ['image/png', 'image/jpeg', 'image/webp'];
const PLAIN_TEXT_MIME_TYPES = ['text/plain;charset=utf-8', 'text/plain'];
// Paste waits for the target window to take focus, polling this often...
const PASTE_POLL_MS = 30;
// ...for at most this long; the text stays on the clipboard either way.
const PASTE_TIMEOUT_MS = 1000;
// Lets the target process its focus change before the keystroke arrives.
const PASTE_SETTLE_MS = 60;

const BLUR_EFFECT_NAME = 'askoala-background-blur';
const DEFAULT_VERTICAL_POSITION = 0.30;

const SUPERVISOR_ENV = 'ASKOALA_SUPERVISOR';
const SUPERVISOR_NAME = 'gnome-shell';
// Respawn a crashed daemon at most this many times per window.
const RESTART_LIMIT = 5;
const RESTART_WINDOW_US = 60 * GLib.USEC_PER_SEC;
const RESTART_DELAY_MS = 1000;

const INTERFACE_XML = `
<node>
  <interface name="com.lonestack.askoala.Platform.Gnome">
    <method name="Ping">
      <arg name="version" type="u" direction="out"/>
    </method>
    <method name="GetCapabilities">
      <arg name="capabilities" type="as" direction="out"/>
    </method>
    <method name="EnsureLauncher">
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="GetLauncherState">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="running" type="b" direction="out"/>
      <arg name="pid" type="s" direction="out"/>
      <arg name="window" type="s" direction="out"/>
    </method>
    <method name="LaunchApp">
      <arg name="desktop_id" type="s" direction="in"/>
      <arg name="new_window" type="b" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="ConfigureWindows">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="blur" type="b" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="SetWindowPosition">
      <arg name="percent" type="u" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="FocusWindow">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="WatchClipboard">
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="GetPasteTarget">
      <arg name="app_name" type="s" direction="out"/>
    </method>
    <method name="Paste">
      <arg name="text" type="s" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="CopyImage">
      <arg name="mime" type="s" direction="in"/>
      <arg name="data" type="ay" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="PasteImage">
      <arg name="mime" type="s" direction="in"/>
      <arg name="data" type="ay" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="OpenUri">
      <arg name="uri" type="s" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="GetSelection">
      <arg name="text" type="s" direction="out"/>
      <arg name="source" type="s" direction="out"/>
    </method>
    <signal name="ClipboardChanged">
      <arg name="text" type="s"/>
      <arg name="source_app" type="s"/>
      <arg name="secret" type="b"/>
    </signal>
    <signal name="ClipboardImageChanged">
      <arg name="mime" type="s"/>
      <arg name="data" type="ay"/>
      <arg name="source_app" type="s"/>
      <arg name="secret" type="b"/>
    </signal>
  </interface>
</node>`;

export default class AskoalaExtension extends Extension {
    enable() {
        this._styledAppId = null;
        this._verticalPosition = DEFAULT_VERTICAL_POSITION;
        this._waylandClient = null;
        this._subprocess = null;
        this._subprocessCancellable = null;
        this._restartTimes = [];
        this._restartSourceId = 0;
        // MetaWindow -> signal handler ids still waiting to fire.
        this._pendingWindows = new Map();
        // Unique bus name of the daemon receiving clipboard changes.
        this._clipboardWatcher = null;
        this._clipboardWatchId = 0;
        // Last focused window that is not Askoala's: the paste target.
        this._previousWindow = null;
        this._previousUnmanagedId = 0;
        this._pasteSourceId = 0;
        this._clipboard = St.Clipboard.get_default();
        this._virtualKeyboard = Clutter.get_default_backend()
            .get_default_seat()
            .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);

        this._dbus = Gio.DBusExportedObject.wrapJSObject(INTERFACE_XML, this);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);
        this._nameOwnerId = Gio.bus_own_name_on_connection(
            Gio.DBus.session,
            BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            null,
            null
        );

        this._windowCreatedId = global.display.connect(
            'window-created',
            (_display, metaWindow) => this._onWindowCreated(metaWindow)
        );
        this._focusWindowId = global.display.connect(
            'notify::focus-window',
            () => this._onFocusWindowChanged()
        );
        this._onFocusWindowChanged();
        this._selection = global.display.get_selection();
        this._ownerChangedId = this._selection.connect(
            'owner-changed',
            (_selection, selectionType) => {
                if (selectionType === Meta.SelectionType.SELECTION_CLIPBOARD)
                    this._onClipboardChanged();
            }
        );

        // Login startup: the supervised daemon replaces any instance that D-Bus
        // or systemd activated before the extension was ready.
        this._startLauncher();
    }

    disable() {
        this._stopLauncher();

        if (this._ownerChangedId)
            this._selection.disconnect(this._ownerChangedId);
        this._ownerChangedId = 0;
        this._selection = null;
        this._unwatchClipboard();
        if (this._focusWindowId)
            global.display.disconnect(this._focusWindowId);
        this._focusWindowId = 0;
        this._setPreviousWindow(null);
        if (this._pasteSourceId)
            GLib.source_remove(this._pasteSourceId);
        this._pasteSourceId = 0;
        this._virtualKeyboard?.run_dispose();
        this._virtualKeyboard = null;
        this._clipboard = null;

        if (this._windowCreatedId)
            global.display.disconnect(this._windowCreatedId);
        this._windowCreatedId = 0;

        for (const [metaWindow, ids] of this._pendingWindows) {
            for (const id of ids)
                metaWindow.disconnect(id);
        }
        this._pendingWindows.clear();

        for (const actor of global.get_window_actors())
            actor.remove_effect_by_name(BLUR_EFFECT_NAME);

        if (this._nameOwnerId)
            Gio.bus_unown_name(this._nameOwnerId);
        this._nameOwnerId = 0;

        this._dbus?.unexport();
        this._dbus = null;
        this._styledAppId = null;
    }

    Ping() {
        return PROTOCOL_VERSION;
    }

    GetCapabilities() {
        return CAPABILITIES;
    }

    EnsureLauncher() {
        return this._startLauncher();
    }

    // window is "missing", "listed" (in Dock and Alt+Tab) or "hidden".
    GetLauncherState(appId) {
        const metaWindow = this._findWindow(appId);
        let window = 'missing';
        if (metaWindow)
            window = metaWindow.skip_taskbar ? 'hidden' : 'listed';
        return [
            this._subprocess !== null,
            this._subprocess?.get_identifier() ?? '',
            window,
        ];
    }

    // Same policy as clicking the app in the Dash: focus a running app,
    // otherwise launch it; new_window asks the app for another window.
    // The Shell launches with its own timestamp, so the app gets focus
    // instead of a "is ready" notification. Returns "activated",
    // "launched", "new-window" or "not-found".
    LaunchApp(desktopId, newWindow) {
        if (Main.sessionMode.isLocked)
            return 'not-found';
        const app = Shell.AppSystem.get_default().lookup_app(desktopId);
        if (!app)
            return 'not-found';
        if (newWindow && app.can_open_new_window()) {
            app.open_new_window(-1);
            return 'new-window';
        }
        const running = app.get_state() === Shell.AppState.RUNNING;
        // A D-Bus call carries no input event, so app.activate() would use a
        // stale or zero timestamp; Mutter's focus-stealing prevention then
        // marks the window "demands attention" (the "is ready" notification)
        // instead of raising it. A fresh server timestamp is newer than the
        // last user input on the launcher window, so the activation wins.
        const time = global.display.get_current_time_roundtrip();
        app.activate_full(-1, time);
        return running ? 'activated' : 'launched';
    }

    // Opens `uri` with its default handler through the Shell's launch
    // context, so the browser is raised like after a click instead of
    // showing "is ready". Returns "opened", "locked" or "failed".
    OpenUri(uri) {
        if (Main.sessionMode.isLocked)
            return 'locked';
        const time = global.display.get_current_time_roundtrip();
        const context = global.create_app_launch_context(time, -1);
        try {
            Gio.AppInfo.launch_default_for_uri(uri, context);
            return 'opened';
        } catch (error) {
            console.warn(`Askoala: cannot open ${uri}: ${error.message}`);
            return 'failed';
        }
    }

    ConfigureWindows(appId, _blur) {
        this._styledAppId = appId;
        for (const actor of global.get_window_actors())
            actor.remove_effect_by_name(BLUR_EFFECT_NAME);
        return true;
    }

    SetWindowPosition(percent) {
        const clamped = Math.max(0, Math.min(100, percent));
        this._verticalPosition = clamped / 100;
        if (this._styledAppId) {
            const metaWindow = this._findWindow(this._styledAppId);
            if (metaWindow)
                this._centerWindow(metaWindow);
        }
        return true;
    }

    FocusWindow(appId) {
        if (Main.sessionMode.isLocked)
            return false;
        const metaWindow = this._findWindow(appId);
        if (!metaWindow)
            return false;
        metaWindow.activate(global.display.get_current_time_roundtrip());
        return true;
    }

    // Only the daemon this extension started may receive clipboard contents;
    // they go to its unique name rather than being broadcast on the bus.
    WatchClipboardAsync(_params, invocation) {
        const sender = invocation.get_sender();
        const expected = this._subprocess?.get_identifier();
        if (!expected) {
            invocation.return_value(new GLib.Variant('(b)', [false]));
            return;
        }
        Gio.DBus.session.call(
            'org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
            'GetConnectionUnixProcessID', new GLib.Variant('(s)', [sender]),
            new GLib.VariantType('(u)'), Gio.DBusCallFlags.NONE, -1, null,
            (connection, result) => {
                let allowed = false;
                try {
                    const [pid] = connection.call_finish(result).deepUnpack();
                    allowed = String(pid) === expected;
                } catch (error) {
                    console.warn(`Askoala: cannot identify clipboard watcher: ${error.message}`);
                }
                if (allowed)
                    this._watchClipboard(sender);
                else
                    console.warn(`Askoala: refused clipboard watcher ${sender}`);
                invocation.return_value(new GLib.Variant('(b)', [allowed]));
            });
    }

    // Name of the app a paste would go to, or "" when there is none.
    GetPasteTarget() {
        const target = this._previousWindow;
        if (!target)
            return '';
        const app = Shell.WindowTracker.get_default().get_window_app(target);
        return app?.get_name() ?? target.get_title() ?? '';
    }

    // Reads the active primary selection, falling back to the clipboard when
    // nothing is highlighted. Returns [text, source] where source is
    // "selection", "clipboard", or "".
    GetSelectionAsync(_params, invocation) {
        if (Main.sessionMode.isLocked || !this._clipboard) {
            invocation.return_value(new GLib.Variant('(ss)', ['', '']));
            return;
        }
        const finish = (text, source) => {
            const value = text && text.length <= MAX_CLIPBOARD_BYTES ? text : '';
            invocation.return_value(new GLib.Variant('(ss)', [value, value ? source : '']));
        };
        const tryClipboard = () => {
            const clipMimes = this._selection?.get_mimetypes(
                Meta.SelectionType.SELECTION_CLIPBOARD) ?? [];
            if (clipMimes.includes(SECRET_MIME_TYPE)) {
                finish('', '');
                return;
            }
            this._clipboard.get_text(St.ClipboardType.CLIPBOARD, (_cb, clipText) => {
                if (clipText && clipText.trim().length > 0)
                    finish(clipText, 'clipboard');
                else
                    finish('', '');
            });
        };
        this._clipboard.get_text(St.ClipboardType.PRIMARY, (_cb, primaryText) => {
            if (primaryText && primaryText.trim().length > 0)
                finish(primaryText, 'selection');
            else
                tryClipboard();
        });
    }

    // Puts `text` on the clipboard (and the primary selection, which some
    // terminals paste on Shift+Insert), focuses the window that was active
    // before Askoala and presses Shift+Insert once it has focus. Returns
    // "scheduled", or "copied" when there is no window to paste into.
    Paste(text) {
        if (Main.sessionMode.isLocked)
            return 'copied';
        this._clipboard.set_text(St.ClipboardType.CLIPBOARD, text);
        this._clipboard.set_text(St.ClipboardType.PRIMARY, text);
        return this._pasteIntoPrevious(() => this._pressShiftInsert());
    }

    // Puts image `data` with `mime` on the clipboard.
    CopyImage(mime, data) {
        if (Main.sessionMode.isLocked || !mime || !data || data.length === 0)
            return false;
        this._clipboard.set_content(St.ClipboardType.CLIPBOARD, mime, GLib.Bytes.new(data));
        return true;
    }

    // Puts image `data` on the clipboard, focuses the previous window and
    // presses Ctrl+V (GUI apps paste images on Ctrl+V rather than Shift+Insert).
    PasteImage(mime, data) {
        if (Main.sessionMode.isLocked || !mime || !data || data.length === 0)
            return 'copied';
        this._clipboard.set_content(St.ClipboardType.CLIPBOARD, mime, GLib.Bytes.new(data));
        return this._pasteIntoPrevious(() => this._pressCtrlV());
    }

    _pasteIntoPrevious(pressKeys) {
        const target = this._previousWindow;
        if (!target)
            return 'copied';
        target.activate(global.display.get_current_time_roundtrip());

        if (this._pasteSourceId)
            GLib.source_remove(this._pasteSourceId);
        const deadline = GLib.get_monotonic_time() + PASTE_TIMEOUT_MS * 1000;
        this._pasteSourceId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, PASTE_POLL_MS, () => {
            if (global.display.focus_window !== target) {
                if (GLib.get_monotonic_time() < deadline)
                    return GLib.SOURCE_CONTINUE;
                console.warn('Askoala: paste target did not take focus; content left on the clipboard');
                this._pasteSourceId = 0;
                return GLib.SOURCE_REMOVE;
            }
            this._pasteSourceId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, PASTE_SETTLE_MS, () => {
                this._pasteSourceId = 0;
                if (global.display.focus_window === target)
                    pressKeys();
                return GLib.SOURCE_REMOVE;
            });
            return GLib.SOURCE_REMOVE;
        });
        return 'scheduled';
    }

    _pressShiftInsert() {
        const time = GLib.get_monotonic_time();
        const press = (key, state) => this._virtualKeyboard.notify_keyval(time, key, state);
        press(Clutter.KEY_Shift_L, Clutter.KeyState.PRESSED);
        press(Clutter.KEY_Insert, Clutter.KeyState.PRESSED);
        press(Clutter.KEY_Insert, Clutter.KeyState.RELEASED);
        press(Clutter.KEY_Shift_L, Clutter.KeyState.RELEASED);
    }

    _pressCtrlV() {
        const time = GLib.get_monotonic_time();
        const press = (key, state) => this._virtualKeyboard.notify_keyval(time, key, state);
        press(Clutter.KEY_Control_L, Clutter.KeyState.PRESSED);
        press(Clutter.KEY_v, Clutter.KeyState.PRESSED);
        press(Clutter.KEY_v, Clutter.KeyState.RELEASED);
        press(Clutter.KEY_Control_L, Clutter.KeyState.RELEASED);
    }

    _watchClipboard(sender) {
        this._unwatchClipboard();
        this._clipboardWatcher = sender;
        this._clipboardWatchId = Gio.bus_watch_name_on_connection(
            Gio.DBus.session, sender, Gio.BusNameWatcherFlags.NONE, null,
            () => this._unwatchClipboard());
    }

    _unwatchClipboard() {
        if (this._clipboardWatchId)
            Gio.bus_unwatch_name(this._clipboardWatchId);
        this._clipboardWatchId = 0;
        this._clipboardWatcher = null;
    }

    _onClipboardChanged() {
        const watcher = this._clipboardWatcher;
        // Staying enabled on the lock screen keeps the daemon alive; nothing
        // copied there (e.g. into the password field) is recorded.
        if (!watcher || Main.sessionMode.isLocked)
            return;
        const mimeTypes = this._selection.get_mimetypes(Meta.SelectionType.SELECTION_CLIPBOARD);
        const secret = mimeTypes.includes(SECRET_MIME_TYPE);
        const focused = global.display.focus_window;
        const app = focused ? Shell.WindowTracker.get_default().get_window_app(focused) : null;
        // Windows without a desktop file get a placeholder id `window:<n>`.
        const appId = app?.get_id();
        const source = appId && !appId.startsWith('window:')
            ? appId
            : focused?.get_wm_class() ?? '';
        const imageMime = IMAGE_MIME_TYPES.find(mime => mimeTypes.includes(mime));
        const hasPlainText = PLAIN_TEXT_MIME_TYPES.some(mime => mimeTypes.includes(mime));
        if (imageMime && !hasPlainText) {
            if (secret) {
                Gio.DBus.session.emit_signal(
                    watcher, OBJECT_PATH, BUS_NAME, 'ClipboardImageChanged',
                    new GLib.Variant('(saysb)', [imageMime, new Uint8Array(), source, true]));
                return;
            }
            this._clipboard.get_content(St.ClipboardType.CLIPBOARD, imageMime, (_clipboard, bytes) => {
                if (!bytes || this._clipboardWatcher !== watcher)
                    return;
                const data = bytes.toArray();
                if (!data || data.length === 0 || data.length > MAX_CLIPBOARD_IMAGE_BYTES)
                    return;
                Gio.DBus.session.emit_signal(
                    watcher, OBJECT_PATH, BUS_NAME, 'ClipboardImageChanged',
                    new GLib.Variant('(saysb)', [imageMime, data, source, false]));
            });
            return;
        }
        this._clipboard.get_text(St.ClipboardType.CLIPBOARD, (_clipboard, text) => {
            if (!text || this._clipboardWatcher !== watcher || text.length > MAX_CLIPBOARD_BYTES)
                return;
            // Secrets are reported without their text so they are never stored.
            Gio.DBus.session.emit_signal(
                watcher, OBJECT_PATH, BUS_NAME, 'ClipboardChanged',
                new GLib.Variant('(ssb)', [secret ? '' : text, source, secret]));
        });
    }

    _isAskoalaWindow(metaWindow) {
        return Boolean(this._waylandClient?.owns_window(metaWindow)) ||
            (this._styledAppId !== null && this._matches(metaWindow, this._styledAppId));
    }

    _onFocusWindowChanged() {
        const focused = global.display.focus_window;
        if (focused && !this._isAskoalaWindow(focused) &&
            focused.get_window_type() === Meta.WindowType.NORMAL)
            this._setPreviousWindow(focused);
    }

    _setPreviousWindow(metaWindow) {
        if (this._previousWindow === metaWindow)
            return;
        if (this._previousUnmanagedId)
            this._previousWindow.disconnect(this._previousUnmanagedId);
        this._previousUnmanagedId = 0;
        this._previousWindow = metaWindow;
        if (metaWindow) {
            this._previousUnmanagedId = metaWindow.connect('unmanaged', () => {
                this._previousUnmanagedId = 0;
                this._previousWindow = null;
            });
        }
    }

    _onWindowCreated(metaWindow) {
        // Once per window, at creation. Mutter refuses to minimize
        // skip-taskbar windows, which is fine because the daemon never
        // minimizes; toggling this state per hide crashed gnome-shell in v4.
        if (this._waylandClient?.owns_window(metaWindow))
            this._waylandClient.hide_from_window_list(metaWindow);

        if (!this._styledAppId)
            return;

        // GPUI commits its xdg_toplevel before set_app_id, so the identifiers
        // are usually still empty here.
        if (this._matches(metaWindow, this._styledAppId)) {
            this._styleWindow(metaWindow);
            return;
        }
        const onIdentified = () => {
            if (!this._matches(metaWindow, this._styledAppId))
                return;
            this._forgetWindow(metaWindow);
            this._styleWindow(metaWindow);
        };
        this._trackWindow(metaWindow, [
            metaWindow.connect('notify::wm-class', onIdentified),
            metaWindow.connect('notify::gtk-application-id', onIdentified),
        ]);
    }

    _styleWindow(metaWindow) {
        // Center once the size is known. 'shown' fires before the first frame
        // is painted, so the move is not visible.
        const id = metaWindow.connect('shown', () => {
            this._forgetWindow(metaWindow);
            this._centerWindow(metaWindow);
        });
        this._trackWindow(metaWindow, [id]);
    }

    _trackWindow(metaWindow, ids) {
        if (!this._pendingWindows.has(metaWindow)) {
            ids.push(metaWindow.connect('unmanaged', () => this._forgetWindow(metaWindow)));
            this._pendingWindows.set(metaWindow, ids);
        } else {
            this._pendingWindows.get(metaWindow).push(...ids);
        }
    }

    _forgetWindow(metaWindow) {
        for (const id of this._pendingWindows.get(metaWindow) ?? [])
            metaWindow.disconnect(id);
        this._pendingWindows.delete(metaWindow);
    }

    _centerWindow(metaWindow) {
        const monitor = Main.layoutManager.currentMonitor;
        const rect = metaWindow.get_frame_rect();
        const x = Math.round(monitor.x + (monitor.width - rect.width) / 2);
        const y = Math.round(monitor.y + (monitor.height - rect.height) * this._verticalPosition);
        metaWindow.move_frame(true, x, y);
    }

    _findWindow(appId) {
        return global.get_window_actors()
            .map(actor => actor.get_meta_window())
            .find(metaWindow => this._matches(metaWindow, appId)) ?? null;
    }

    _matches(metaWindow, appId) {
        return [
            metaWindow.get_wm_class(),
            metaWindow.get_gtk_application_id(),
        ].includes(appId);
    }

    _resolveExecutable() {
        const candidates = [
            GLib.getenv('ASKOALA_EXECUTABLE'),
            GLib.find_program_in_path('askoala'),
            GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'askoala']),
            '/usr/bin/askoala',
        ];
        return candidates.find(path =>
            path && GLib.file_test(path, GLib.FileTest.IS_EXECUTABLE)) ?? null;
    }

    // The daemon must be spawned through Meta.WaylandClient: GNOME only lets
    // an extension hide windows of clients it started from the window list.
    _startLauncher() {
        if (this._subprocess)
            return true;
        if (!Meta.is_wayland_compositor())
            return false;

        const executable = this._resolveExecutable();
        if (!executable) {
            console.warn('Askoala: daemon executable not found; not supervising');
            return false;
        }

        // Route daemon output to the journal under its own identifier.
        const journal = GLib.find_program_in_path('systemd-cat');
        const argv = journal
            ? [journal, '-t', 'askoala', executable, 'daemon']
            : [executable, 'daemon'];
        const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.NONE});
        launcher.setenv(SUPERVISOR_ENV, SUPERVISOR_NAME, true);

        try {
            if (Meta.WaylandClient.new_subprocess) {
                this._waylandClient = Meta.WaylandClient.new_subprocess(
                    global.context, launcher, argv);
                this._subprocess = this._waylandClient.get_subprocess();
            } else {
                this._waylandClient = Meta.WaylandClient.new(global.context, launcher);
                this._subprocess = this._waylandClient.spawnv(global.display, argv);
            }
        } catch (error) {
            console.error(`Askoala: failed to start daemon: ${error.message}`);
            this._waylandClient = null;
            this._subprocess = null;
            return false;
        } finally {
            launcher.close?.();
        }

        const subprocess = this._subprocess;
        this._subprocessCancellable = new Gio.Cancellable();
        subprocess.wait_async(this._subprocessCancellable, () => {
            if (this._subprocess !== subprocess)
                return;
            console.warn(`Askoala: daemon exited (status ${subprocess.get_exit_status()})`);
            this._subprocess = null;
            this._waylandClient = null;
            this._subprocessCancellable = null;
            this._scheduleRestart();
        });
        return true;
    }

    _scheduleRestart() {
        const now = GLib.get_monotonic_time();
        this._restartTimes = this._restartTimes.filter(time => now - time < RESTART_WINDOW_US);
        if (this._restartTimes.length >= RESTART_LIMIT) {
            console.error('Askoala: daemon keeps exiting; giving up until re-enabled');
            return;
        }
        this._restartTimes.push(now);
        this._restartSourceId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, RESTART_DELAY_MS, () => {
            this._restartSourceId = 0;
            this._startLauncher();
            return GLib.SOURCE_REMOVE;
        });
    }

    _stopLauncher() {
        if (this._restartSourceId)
            GLib.source_remove(this._restartSourceId);
        this._restartSourceId = 0;
        this._restartTimes = [];

        const subprocess = this._subprocess;
        this._subprocess = null;
        this._waylandClient = null;
        this._subprocessCancellable?.cancel();
        this._subprocessCancellable = null;
        subprocess?.send_signal(15);
    }
}
