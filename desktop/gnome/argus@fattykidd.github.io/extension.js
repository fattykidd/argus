// Opens and controls apps for the Argus agent.
//
// GNOME doesn't let programs outside the shell take the focus or press keys, so this part has to
// live inside it. Everything that touches an app comes with the list of apps it's meant for, and
// does nothing if another one is in front. It doesn't see what is in the windows, and it's off
// while the screen is locked.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const NAME = 'io.github.fattykidd.Argus';
const PATH = '/io/github/fattykidd/Argus';
const INTERFACE = `
<node>
  <interface name="io.github.fattykidd.Argus">
    <method name="Running">
      <arg type="as" direction="out" name="apps"/>
    </method>
    <method name="Front">
      <arg type="s" direction="out" name="app"/>
    </method>
    <method name="Open">
      <arg type="s" direction="in" name="app"/>
      <arg type="b" direction="out" name="found"/>
    </method>
    <method name="NextWindow">
      <arg type="as" direction="in" name="apps"/>
      <arg type="b" direction="in" name="backwards"/>
      <arg type="b" direction="out" name="done"/>
    </method>
    <method name="CloseWindow">
      <arg type="as" direction="in" name="apps"/>
      <arg type="b" direction="out" name="done"/>
    </method>
    <method name="Press">
      <arg type="as" direction="in" name="apps"/>
      <arg type="s" direction="in" name="key"/>
      <arg type="b" direction="out" name="done"/>
    </method>
    <method name="Type">
      <arg type="as" direction="in" name="apps"/>
      <arg type="s" direction="in" name="text"/>
      <arg type="b" direction="out" name="done"/>
    </method>
  </interface>
</node>`;

// Every key there is. No other combinations with Ctrl or Alt, and none with Super.
const KEYS = {
    'up': [Clutter.KEY_Up],
    'down': [Clutter.KEY_Down],
    'left': [Clutter.KEY_Left],
    'right': [Clutter.KEY_Right],
    'enter': [Clutter.KEY_Return],
    'escape': [Clutter.KEY_Escape],
    'parent-folder': [Clutter.KEY_Alt_L, Clutter.KEY_Up],
    'previous-page': [Clutter.KEY_Alt_L, Clutter.KEY_Left],
    'backspace': [Clutter.KEY_BackSpace],
    'next-field': [Clutter.KEY_Tab],
    'previous-field': [Clutter.KEY_Shift_L, Clutter.KEY_Tab],
    'next-section': [Clutter.KEY_F6],
    'find': [Clutter.KEY_Control_L, Clutter.KEY_f],
};

class Apps {
    _system = Shell.AppSystem.get_default();
    _tracker = Shell.WindowTracker.get_default();

    constructor() {
        // GNOME 46 has no context yet. Made right away, because apps on a PC without a real
        // keyboard miss what is typed before they know there is one.
        const backend = global.stage.context?.get_backend() ?? Clutter.get_default_backend();
        this._keyboard = backend.get_default_seat()
            .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    }

    // The names of the open apps' files, such as "org.gnome.Nautilus.desktop".
    Running() {
        return this._system.get_running().map(app => app.get_id());
    }

    // The app in front, or nothing. The overview and GNOME's own questions, such as one for
    // a password, count as nothing.
    Front() {
        if (Main.overview.visible || Main.modalCount > 0)
            return '';
        return this._tracker.focus_app?.get_id() ?? '';
    }

    // False if there is no such app.
    Open(id) {
        const app = this._system.lookup_app(id);
        if (!app)
            return false;

        // In front already? Then go to its next window.
        if (this.Front() === id && this.NextWindow([id], false))
            return true;

        // The window that was used last comes first.
        const [window] = app.get_windows();
        if (window)
            Main.activateWindow(window);
        else
            app.activate();
        // A new app would otherwise open behind the overview.
        Main.overview.hide();
        return true;
    }

    // Always in the same order, so that going on leads past all of them.
    NextWindow(apps, backwards) {
        if (!apps.includes(this.Front()))
            return false;
        const windows = this._tracker.focus_app.get_windows()
            .filter(window => !window.skip_taskbar)
            .sort((a, b) => a.get_stable_sequence() - b.get_stable_sequence());
        const now = windows.indexOf(global.display.focus_window);
        const next = windows.at((now + (backwards ? -1 : 1)) % windows.length);
        if (next)
            Main.activateWindow(next);
        return true;
    }

    // As politely as its own close button: the app can still ask to save something.
    CloseWindow(apps) {
        if (!apps.includes(this.Front()))
            return false;
        global.display.focus_window.delete(global.get_current_time());
        return true;
    }

    Press(apps, key) {
        if (!Object.hasOwn(KEYS, key) || !apps.includes(this.Front()))
            return false;
        this._pressTogether(KEYS[key]);
        return true;
    }

    Type(apps, text) {
        // Letters, numbers and signs. Enter and the like have their own names above.
        if (/\p{C}/u.test(text) || !apps.includes(this.Front()))
            return false;
        // A letter that isn't on this keyboard goes straight into the text field.
        if (/[^\x20-\x7e]/.test(text) && Main.inputMethod.currentFocus) {
            Main.inputMethod.commit(text);
            return true;
        }
        for (const letter of text)
            this._pressTogether([Clutter.unicode_to_keysym(letter.codePointAt(0))]);
        return true;
    }

    _pressTogether(keys) {
        const notify = (key, state) =>
            this._keyboard.notify_keyval(GLib.get_monotonic_time(), key, state);
        keys.forEach(key => notify(key, Clutter.KeyState.PRESSED));
        keys.toReversed().forEach(key => notify(key, Clutter.KeyState.RELEASED));
    }
}

export default class ArgusExtension extends Extension {
    enable() {
        this._object = Gio.DBusExportedObject.wrapJSObject(INTERFACE, new Apps());
        this._object.export(Gio.DBus.session, PATH);
        this._name = Gio.bus_own_name_on_connection(
            Gio.DBus.session, NAME, Gio.BusNameOwnerFlags.NONE, null, null);
    }

    disable() {
        Gio.bus_unown_name(this._name);
        this._object.unexport();
        this._name = null;
        this._object = null;
    }
}
