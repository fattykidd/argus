// Opens and controls apps for the Briareos agent.
//
// GNOME doesn't let programs outside the shell take the focus or press keys, so this part has to
// live inside it. Everything that touches an app comes with the list of apps it's meant for, and
// does nothing if another one is in front. The mouse moves everywhere, but only clicks and scrolls
// on a window of those apps. This doesn't see what is in the windows, and it's off while the
// screen is locked.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Mtk from 'gi://Mtk';
import Shell from 'gi://Shell';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const NAME = 'io.github.fattykidd.Briareos';
const PATH = '/io/github/fattykidd/Briareos';
const INTERFACE = `
<node>
  <interface name="io.github.fattykidd.Briareos">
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
    <method name="Point">
      <arg type="as" direction="in" name="apps"/>
      <arg type="a(sdd)" direction="in" name="steps"/>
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

const BUTTONS = {
    'left': Clutter.BUTTON_PRIMARY,
    'right': Clutter.BUTTON_SECONDARY,
};
// A button that is held lets go if nothing comes any more, in milliseconds.
const LET_GO = 5000;
// For this long the mouse is where we put it, even if GNOME doesn't say so yet.
const SETTLED = 200;

class Mouse {
    _held = null;
    _timer = 0;
    _at = null;
    _movedAt = 0;

    constructor(seat, apps) {
        this._device = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
        this._apps = apps;
    }

    // Steps are ["move", x, y], ["scroll", x, y], ["scroll-end", 0, 0], ["press-left", 0, 0] and
    // so on. False if one of them wasn't allowed; the ones after it are left out then.
    run(allowed, steps) {
        const done = steps.every(step => this._step(allowed, ...step));
        this._waitToLetGo(allowed);
        return done;
    }

    letGo(allowed = []) {
        this._clearTimer();
        if (this._held === null)
            return;
        // Dropping something on an app that isn't allowed would be a way in, so call it off. A
        // window that is being moved can go anywhere.
        if (!global.display.is_grabbed() && !this._mayTouch(allowed))
            this._apps.Press(allowed, 'escape');
        this._button(this._held, Clutter.ButtonState.RELEASED);
        this._held = null;
    }

    _step(allowed, kind, x, y) {
        switch (kind) {
        case 'move':
            this._move(x, y);
            return true;
        case 'scroll':
        case 'scroll-end':
            return this._scroll(allowed, x, y, kind === 'scroll-end');
        case 'press-left':
        case 'press-right':
            return this._press(allowed, BUTTONS[kind.slice('press-'.length)]);
        case 'release':
            this.letGo(allowed);
            return true;
        default:
            return false;
        }
    }

    // A move arrives a moment later, and until then GNOME gives the old place. So this remembers
    // it, which also makes sure that a click lands exactly where it was allowed.
    _place() {
        if (this._at === null || Date.now() - this._movedAt > SETTLED) {
            const [x, y] = global.get_pointer();
            this._at = [x, y];
        }
        return this._at;
    }

    _move(dx, dy) {
        const [oldX, oldY] = this._place();
        const [x, y] = [oldX + dx, oldY + dy];
        const isOn = monitor => x >= monitor.x && x < monitor.x + monitor.width &&
            y >= monitor.y && y < monitor.y + monitor.height;
        const monitors = Main.layoutManager.monitors;
        // Past the edge of every screen: stay on the one it's on.
        const monitor = monitors.find(isOn) ??
            monitors[global.display.get_monitor_index_for_rect(
                new Mtk.Rectangle({x: Math.floor(oldX), y: Math.floor(oldY), width: 1, height: 1}))] ??
            Main.layoutManager.primaryMonitor;
        this._put(
            Math.clamp(x, monitor.x, monitor.x + monitor.width - 1),
            Math.clamp(y, monitor.y, monitor.y + monitor.height - 1));
    }

    _put(x, y) {
        this._at = [x, y];
        this._movedAt = Date.now();
        this._device.notify_absolute_motion(GLib.get_monotonic_time(), x, y);
    }

    _press(allowed, button) {
        if (this._held !== null || !this._mayTouch(allowed))
            return false;
        this._put(...this._place());
        this._button(button, Clutter.ButtonState.PRESSED);
        this._held = button;
        return true;
    }

    _button(button, state) {
        this._device.notify_button(GLib.get_monotonic_time(), button, state);
    }

    _scroll(allowed, dx, dy, isEnd) {
        if (!this._mayTouch(allowed))
            return false;
        // The end lets a page roll on for a moment, as with a real touchpad.
        const flags = isEnd
            ? Clutter.ScrollFinishFlags.HORIZONTAL | Clutter.ScrollFinishFlags.VERTICAL
            : Clutter.ScrollFinishFlags.NONE;
        this._device.notify_scroll_continuous(
            GLib.get_monotonic_time(), dx, dy, Clutter.ScrollSource.FINGER, flags);
        return true;
    }

    // Whether the mouse is on a window of an allowed app. What GNOME draws itself doesn't count:
    // the top bar, the overview, its menus and its questions.
    _mayTouch(allowed) {
        // A click next to the menu of a title bar only closes it, so that's fine anywhere.
        if (this._apps.hasWindowMenu())
            return allowed.includes(this._apps.Front());
        if (this._apps.isCovered())
            return false;
        let actor = global.stage.get_actor_at_pos(Clutter.PickMode.REACTIVE, ...this._place());
        while (actor && !(actor instanceof Meta.WindowActor))
            actor = actor.get_parent();
        // A menu or a question of an app belongs to the window it came from.
        for (let window = actor?.meta_window; window; window = window.get_transient_for()) {
            const app = this._apps.appOf(window);
            if (app)
                return allowed.includes(app.get_id());
        }
        return false;
    }

    _waitToLetGo(allowed) {
        this._clearTimer();
        if (this._held === null)
            return;
        this._timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, LET_GO, () => {
            this._timer = 0;
            this.letGo(allowed);
            return GLib.SOURCE_REMOVE;
        });
    }

    _clearTimer() {
        if (this._timer)
            GLib.source_remove(this._timer);
        this._timer = 0;
    }
}

class Apps {
    _system = Shell.AppSystem.get_default();
    _tracker = Shell.WindowTracker.get_default();

    constructor() {
        // GNOME 46 has no context yet. Made right away, because apps on a PC without a real
        // keyboard miss what is typed before they know there is one.
        const backend = global.stage.context?.get_backend() ?? Clutter.get_default_backend();
        const seat = backend.get_default_seat();
        this._keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        this._mouse = new Mouse(seat, this);
    }

    destroy() {
        this._mouse.letGo();
    }

    appOf(window) {
        return this._tracker.get_window_app(window);
    }

    // The names of the open apps' files, such as "org.gnome.Nautilus.desktop".
    Running() {
        return this._system.get_running().map(app => app.get_id());
    }

    // The app in front, or nothing. The overview and GNOME's own questions, such as one for
    // a password, count as nothing.
    Front() {
        if (this.isCovered())
            return '';
        return this._tracker.focus_app?.get_id() ?? '';
    }

    isCovered() {
        return Main.overview.visible || Main.modalCount > (this.hasWindowMenu() ? 1 : 0);
    }

    // The menu that a right-click on a title bar opens. GNOME draws it, but it's about the window
    // in front. Without this, nobody could close it from afar.
    hasWindowMenu() {
        return Main.uiGroup.get_children().some(actor =>
            actor.visible && actor instanceof St.Widget && actor.has_style_class_name('window-menu'));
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
        this.pressKeys(KEYS[key]);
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
            this.pressKeys([Clutter.unicode_to_keysym(letter.codePointAt(0))]);
        return true;
    }

    Point(apps, steps) {
        return this._mouse.run(apps, steps);
    }

    pressKeys(keys) {
        const notify = (key, state) =>
            this._keyboard.notify_keyval(GLib.get_monotonic_time(), key, state);
        keys.forEach(key => notify(key, Clutter.KeyState.PRESSED));
        keys.toReversed().forEach(key => notify(key, Clutter.KeyState.RELEASED));
    }
}

export default class BriareosExtension extends Extension {
    enable() {
        this._apps = new Apps();
        this._object = Gio.DBusExportedObject.wrapJSObject(INTERFACE, this._apps);
        this._object.export(Gio.DBus.session, PATH);
        this._name = Gio.bus_own_name_on_connection(
            Gio.DBus.session, NAME, Gio.BusNameOwnerFlags.NONE, null, null);
    }

    disable() {
        Gio.bus_unown_name(this._name);
        this._object.unexport();
        this._apps.destroy();
        this._apps = null;
        this._name = null;
        this._object = null;
    }
}
