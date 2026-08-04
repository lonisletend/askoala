import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const BUS_NAME = 'io.askoala.Platform.P0';
const OBJECT_PATH = '/io/askoala/Platform/P0';
const EFFECT_NAME = 'askoala-p0-background-blur';
const CLIPBOARD_TYPE = St.ClipboardType.CLIPBOARD;

const INTERFACE_XML = `
<node>
  <interface name="io.askoala.Platform.P0">
    <method name="Ping">
      <arg name="version" type="u" direction="out"/>
    </method>
    <method name="ShowWindow">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="ToggleWindow">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="HideWindow">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="SetHideOnFocusLoss">
      <arg name="enabled" type="b" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="ApplyBlur">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="RemoveBlur">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="PasteText">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="text" type="s" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <signal name="ClipboardChanged">
      <arg name="text" type="s"/>
      <arg name="source_app" type="s"/>
    </signal>
  </interface>
</node>`;

export default class AskoalaP0Extension extends Extension {
    enable() {
        this._clipboard = St.Clipboard.get_default();
        this._previousWindow = null;
        this._pasteTimeoutId = 0;
        this._hideOnFocusLoss = true;
        this._managedAppId = null;
        this._targetWasFocused = false;

        const seat = Clutter.get_default_backend().get_default_seat();
        this._virtualKeyboard = seat.create_virtual_device(
            Clutter.InputDeviceType.KEYBOARD_DEVICE
        );

        this._dbus = Gio.DBusExportedObject.wrapJSObject(INTERFACE_XML, this);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);
        this._nameOwnerId = Gio.bus_own_name_on_connection(
            Gio.DBus.session,
            BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            null,
            null
        );

        this._selection = global.display.get_selection();
        this._selectionOwnerChangedId = this._selection.connect(
            'owner-changed',
            (_selection, selectionType) => {
                if (selectionType === Meta.SelectionType.SELECTION_CLIPBOARD)
                    this._emitClipboardChanged();
            }
        );
        this._focusWindowChangedId = global.display.connect(
            'notify::focus-window',
            () => this._onFocusWindowChanged()
        );
    }

    disable() {
        if (this._pasteTimeoutId)
            GLib.source_remove(this._pasteTimeoutId);
        this._pasteTimeoutId = 0;

        if (this._selectionOwnerChangedId)
            this._selection.disconnect(this._selectionOwnerChangedId);
        this._selectionOwnerChangedId = 0;
        this._selection = null;

        if (this._focusWindowChangedId)
            global.display.disconnect(this._focusWindowChangedId);
        this._focusWindowChangedId = 0;

        if (this._nameOwnerId)
            Gio.bus_unown_name(this._nameOwnerId);
        this._nameOwnerId = 0;

        this._dbus?.unexport();
        this._dbus = null;

        for (const actor of global.get_window_actors())
            actor.remove_effect_by_name(EFFECT_NAME);

        this._virtualKeyboard?.run_dispose();
        this._virtualKeyboard = null;
        this._clipboard = null;
        this._previousWindow = null;
        this._managedAppId = null;
        this._targetWasFocused = false;
    }

    Ping() {
        return 2;
    }

    ShowWindow(appId) {
        const target = this._findWindow(appId);
        if (!target)
            return false;

        const focused = global.display.focus_window;
        if (focused && focused !== target.metaWindow)
            this._previousWindow = focused;

        this._managedAppId = appId;
        this._targetWasFocused = false;
        this._setWindowMinimized(target, false);
        this._centerWindow(target.metaWindow);
        this._applyBlur(target.actor);
        target.metaWindow.activate(global.get_current_time());
        return true;
    }

    ToggleWindow(appId) {
        const target = this._findWindow(appId);
        if (!target)
            return false;

        if (target.metaWindow.minimized)
            return this.ShowWindow(appId);
        return this.HideWindow(appId);
    }

    HideWindow(appId) {
        const target = this._findWindow(appId);
        if (!target)
            return false;

        this._targetWasFocused = false;
        this._setWindowMinimized(target, true);
        this._activatePreviousWindow();
        return true;
    }

    SetHideOnFocusLoss(enabled) {
        this._hideOnFocusLoss = enabled;
        return true;
    }

    ApplyBlur(appId) {
        const target = this._findWindow(appId);
        if (!target)
            return false;

        this._applyBlur(target.actor);
        return true;
    }

    RemoveBlur(appId) {
        const target = this._findWindow(appId);
        if (!target)
            return false;

        target.actor.remove_effect_by_name(EFFECT_NAME);
        return true;
    }

    PasteText(appId, text) {
        const target = this._findWindow(appId);
        this._clipboard.set_text(CLIPBOARD_TYPE, text);
        this._targetWasFocused = false;
        if (target)
            this._setWindowMinimized(target, true);
        this._activatePreviousWindow();

        if (this._pasteTimeoutId)
            GLib.source_remove(this._pasteTimeoutId);
        this._pasteTimeoutId = GLib.timeout_add(
            GLib.PRIORITY_DEFAULT,
            80,
            () => {
                this._injectPaste();
                this._pasteTimeoutId = 0;
                return GLib.SOURCE_REMOVE;
            }
        );
        return true;
    }

    _findWindow(appId) {
        for (const actor of global.get_window_actors()) {
            const metaWindow = actor.get_meta_window();
            const identifiers = [
                metaWindow.get_wm_class(),
                metaWindow.get_gtk_application_id(),
            ];
            if (identifiers.includes(appId))
                return {actor, metaWindow};
        }
        return null;
    }

    _centerWindow(metaWindow) {
        const monitor = Main.layoutManager.currentMonitor;
        const rect = metaWindow.get_frame_rect();
        const x = Math.round(monitor.x + (monitor.width - rect.width) / 2);
        const y = Math.round(monitor.y + (monitor.height - rect.height) * 0.24);
        metaWindow.move_frame(true, x, y);
    }

    _applyBlur(actor) {
        actor.remove_effect_by_name(EFFECT_NAME);
        actor.add_effect_with_name(EFFECT_NAME, new Shell.BlurEffect({
            brightness: 0.82,
            mode: Shell.BlurMode.BACKGROUND,
            radius: 28,
        }));
    }

    _setWindowMinimized(target, minimized) {
        if (target.metaWindow.minimized === minimized)
            return;

        Main.wm.skipNextEffect(target.actor);
        if (minimized)
            target.metaWindow.minimize();
        else
            target.metaWindow.unminimize();
    }

    _onFocusWindowChanged() {
        if (!this._hideOnFocusLoss || !this._managedAppId)
            return;

        const target = this._findWindow(this._managedAppId);
        if (!target) {
            this._managedAppId = null;
            this._targetWasFocused = false;
            return;
        }

        if (global.display.focus_window === target.metaWindow) {
            this._targetWasFocused = true;
            return;
        }

        if (!this._targetWasFocused || target.metaWindow.minimized)
            return;

        this._targetWasFocused = false;
        this._setWindowMinimized(target, true);
    }

    _activatePreviousWindow() {
        if (this._previousWindow)
            this._previousWindow.activate(global.get_current_time());
    }

    _injectPaste() {
        const time = Clutter.get_current_event_time() * 1000;
        this._virtualKeyboard.notify_keyval(
            time,
            Clutter.KEY_Shift_L,
            Clutter.KeyState.PRESSED
        );
        this._virtualKeyboard.notify_keyval(
            time,
            Clutter.KEY_Insert,
            Clutter.KeyState.PRESSED
        );
        this._virtualKeyboard.notify_keyval(
            time,
            Clutter.KEY_Insert,
            Clutter.KeyState.RELEASED
        );
        this._virtualKeyboard.notify_keyval(
            time,
            Clutter.KEY_Shift_L,
            Clutter.KeyState.RELEASED
        );
    }

    _emitClipboardChanged() {
        const sourceApp = global.display.focus_window?.get_wm_class() ?? '';
        this._clipboard.get_text(CLIPBOARD_TYPE, (_clipboard, text) => {
            if (!text || !this._dbus)
                return;
            this._dbus.emit_signal(
                'ClipboardChanged',
                new GLib.Variant('(ss)', [text, sourceApp])
            );
        });
    }
}
