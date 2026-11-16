import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const BUS_NAME = 'io.askoala.Platform.Gnome';
const OBJECT_PATH = '/io/askoala/Platform/Gnome';
const PROTOCOL_VERSION = 1;
const CAPABILITIES = ['window-control-v1', 'focus-policy-v1'];

const INTERFACE_XML = `
<node>
  <interface name="io.askoala.Platform.Gnome">
    <method name="Ping">
      <arg name="version" type="u" direction="out"/>
    </method>
    <method name="GetCapabilities">
      <arg name="capabilities" type="as" direction="out"/>
    </method>
    <method name="RegisterWindow">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="start_hidden" type="b" direction="in"/>
      <arg name="hide_on_focus_loss" type="b" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="ShowWindow">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="HideWindow">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="ToggleWindow">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <method name="GetWindowState">
      <arg name="app_id" type="s" direction="in"/>
      <arg name="state" type="s" direction="out"/>
    </method>
    <method name="SetHideOnFocusLoss">
      <arg name="enabled" type="b" direction="in"/>
      <arg name="success" type="b" direction="out"/>
    </method>
    <signal name="WindowStateChanged">
      <arg name="app_id" type="s"/>
      <arg name="state" type="s"/>
    </signal>
  </interface>
</node>`;

export default class AskoalaExtension extends Extension {
    enable() {
        this._managedAppId = null;
        this._startHidden = true;
        this._hideOnFocusLoss = true;
        this._targetWasFocused = false;
        this._previousWindow = null;

        this._dbus = Gio.DBusExportedObject.wrapJSObject(INTERFACE_XML, this);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);
        this._nameOwnerId = Gio.bus_own_name_on_connection(
            Gio.DBus.session,
            BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            null,
            null
        );

        this._focusWindowChangedId = global.display.connect(
            'notify::focus-window',
            () => this._onFocusWindowChanged()
        );
        this._windowCreatedId = global.display.connect(
            'window-created',
            (_display, metaWindow) => this._onWindowCreated(metaWindow)
        );
    }

    disable() {
        if (this._focusWindowChangedId)
            global.display.disconnect(this._focusWindowChangedId);
        this._focusWindowChangedId = 0;

        if (this._windowCreatedId)
            global.display.disconnect(this._windowCreatedId);
        this._windowCreatedId = 0;

        if (this._nameOwnerId)
            Gio.bus_unown_name(this._nameOwnerId);
        this._nameOwnerId = 0;

        this._dbus?.unexport();
        this._dbus = null;
        this._managedAppId = null;
        this._previousWindow = null;
        this._targetWasFocused = false;
    }

    Ping() {
        return PROTOCOL_VERSION;
    }

    GetCapabilities() {
        return CAPABILITIES;
    }

    RegisterWindow(appId, startHidden, hideOnFocusLoss) {
        this._managedAppId = appId;
        this._startHidden = startHidden;
        this._hideOnFocusLoss = hideOnFocusLoss;
        this._targetWasFocused = false;

        const target = this._findWindow(appId);
        if (target && startHidden)
            this._setWindowMinimized(target, true);
        return true;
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
        target.metaWindow.activate(global.get_current_time());
        this._emitWindowState(appId, 'visible');
        return true;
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

    ToggleWindow(appId) {
        const target = this._findWindow(appId);
        if (!target)
            return false;

        if (target.metaWindow.minimized)
            return this.ShowWindow(appId);
        return this.HideWindow(appId);
    }

    GetWindowState(appId) {
        return this._windowState(this._findWindow(appId));
    }

    SetHideOnFocusLoss(enabled) {
        this._hideOnFocusLoss = enabled;
        return true;
    }

    _onWindowCreated(metaWindow) {
        if (!this._managedAppId || !this._matches(metaWindow, this._managedAppId))
            return;

        GLib.idle_add(GLib.PRIORITY_HIGH_IDLE, () => {
            const target = this._findWindow(this._managedAppId);
            if (target && this._startHidden)
                this._setWindowMinimized(target, true);
            return GLib.SOURCE_REMOVE;
        });
    }

    _onFocusWindowChanged() {
        if (!this._hideOnFocusLoss || !this._managedAppId)
            return;

        const target = this._findWindow(this._managedAppId);
        if (!target) {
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

    _findWindow(appId) {
        for (const actor of global.get_window_actors()) {
            const metaWindow = actor.get_meta_window();
            if (this._matches(metaWindow, appId))
                return {actor, metaWindow};
        }
        return null;
    }

    _matches(metaWindow, appId) {
        return [
            metaWindow.get_wm_class(),
            metaWindow.get_gtk_application_id(),
        ].includes(appId);
    }

    _windowState(target) {
        if (!target)
            return 'missing';
        return target.metaWindow.minimized ? 'minimized' : 'visible';
    }

    _setWindowMinimized(target, minimized) {
        if (target.metaWindow.minimized === minimized) {
            this._emitWindowState(
                this._managedAppId,
                minimized ? 'minimized' : 'visible'
            );
            return;
        }

        Main.wm.skipNextEffect(target.actor);
        if (minimized)
            target.metaWindow.minimize();
        else
            target.metaWindow.unminimize();
        this._emitWindowState(
            this._managedAppId,
            minimized ? 'minimized' : 'visible'
        );
    }

    _centerWindow(metaWindow) {
        const monitor = Main.layoutManager.currentMonitor;
        const rect = metaWindow.get_frame_rect();
        const x = Math.round(monitor.x + (monitor.width - rect.width) / 2);
        const y = Math.round(monitor.y + (monitor.height - rect.height) * 0.24);
        metaWindow.move_frame(true, x, y);
    }

    _activatePreviousWindow() {
        if (this._previousWindow)
            this._previousWindow.activate(global.get_current_time());
    }

    _emitWindowState(appId, state) {
        if (!appId || !this._dbus)
            return;
        this._dbus.emit_signal(
            'WindowStateChanged',
            new GLib.Variant('(ss)', [appId, state])
        );
    }
}
