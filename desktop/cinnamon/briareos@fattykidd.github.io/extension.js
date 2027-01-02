// Opens and controls apps for the Briareos agent.
//
// The sister of the one for GNOME, for the same agent. Everything that touches an app comes with
// the list of apps it's meant for, and does nothing if another one is in front. The mouse moves
// everywhere, but only clicks and scrolls on a window of those apps. This doesn't see what is in
// the windows, and it refuses everything while the screen is locked.

const Cinnamon = imports.gi.Cinnamon;
const Clutter = imports.gi.Clutter;
const Gio = imports.gi.Gio;
const GLib = imports.gi.GLib;
const Meta = imports.gi.Meta;
const St = imports.gi.St;

const Main = imports.ui.main;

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

const SCREENSAVER = `
<node>
  <interface name="org.cinnamon.ScreenSaver">
    <method name="GetActive">
      <arg type="b" direction="out" name="active"/>
    </method>
    <signal name="ActiveChanged">
      <arg type="b" name="active"/>
    </signal>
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
    constructor(seat, apps) {
        this._held = null;
        this._start = null;
        this._timer = 0;
        this._at = null;
        this._movedAt = 0;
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
        const isMoving = global.display.get_grab_op() !== Meta.GrabOp.NONE;
        if (isMoving || this._mayTouch(allowed)) {
            this._button(this._held, Clutter.ButtonState.RELEASED);
        } else {
            // Most apps call it off for Escape. For the others it's dropped where it came from,
            // which changes nothing.
            const place = this._place();
            if (allowed.includes(this._apps.front()))
                this._apps.pressKeys(KEYS['escape']);
            this._put(...this._start);
            this._button(this._held, Clutter.ButtonState.RELEASED);
            this._put(...place);
        }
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

    // A move arrives a moment later, and until then Cinnamon gives the old place. So this remembers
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
                new Meta.Rectangle({x: Math.floor(oldX), y: Math.floor(oldY), width: 1, height: 1}))] ??
            Main.layoutManager.primaryMonitor;
        this._put(
            Math.min(Math.max(x, monitor.x), monitor.x + monitor.width - 1),
            Math.min(Math.max(y, monitor.y), monitor.y + monitor.height - 1));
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
        this._start = this._place();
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

    // Whether the mouse is on a window of an allowed app. What Cinnamon draws itself doesn't count:
    // the panel, its menus and its questions.
    _mayTouch(allowed) {
        // A click next to the menu of a title bar only closes it, so that's fine anywhere.
        if (this._apps.hasWindowMenu())
            return allowed.includes(this._apps.front());
        if (this._apps.isCovered())
            return false;
        let actor = global.stage.get_actor_at_pos(Clutter.PickMode.REACTIVE, ...this._place());
        while (actor && !(actor instanceof Meta.WindowActor))
            actor = actor.get_parent();
        // A menu or a question of an app belongs to the window it came from.
        for (let window = actor && actor.get_meta_window(); window; window = window.get_transient_for()) {
            const app = this._apps.appOf(window);
            if (app)
                return allowed.includes(fileOf(app));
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

// The name of an app's file, such as "nemo.desktop". Cinnamon adds something to those of a Flatpak.
function fileOf(app) {
    return app ? app.get_id().replace(/:flatpak$/, '') : '';
}

class Apps {
    constructor() {
        this._system = Cinnamon.AppSystem.get_default();
        this._tracker = Cinnamon.WindowTracker.get_default();
        const seat = Clutter.get_default_backend().get_default_seat();
        this._keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        this._mouse = new Mouse(seat, this);
        this._watchLock();
    }

    destroy() {
        this._mouse.letGo();
        if (this._lock) {
            this._lock.disconnect(this._ownerSignal);
            this._lock.disconnectSignal(this._lockSignal);
        }
    }

    // From version 6.7 on Cinnamon says so itself. Before that, the lock screen is a program of
    // its own.
    _watchLock() {
        this._isLocked = false;
        if (Main.screensaverController)
            return;
        // Locked until we know better
        this._isLocked = true;
        const Proxy = Gio.DBusProxy.makeProxyWrapper(SCREENSAVER);
        this._lock = new Proxy(
            Gio.DBus.session, 'org.cinnamon.ScreenSaver', '/org/cinnamon/ScreenSaver',
            () => this._askLock(), null, Gio.DBusProxyFlags.DO_NOT_AUTO_START);
        this._ownerSignal = this._lock.connect('notify::g-name-owner', () => this._askLock());
        this._lockSignal = this._lock.connectSignal('ActiveChanged', (_proxy, _sender, [isActive]) => {
            this._isLocked = isActive;
            if (isActive)
                this._mouse.letGo();
        });
    }

    // If it isn't running, it can't have locked anything either.
    _askLock() {
        if (!this._lock.g_name_owner) {
            this._isLocked = false;
            return;
        }
        this._lock.GetActiveRemote((result, error) => {
            this._isLocked = error ? true : result[0];
        });
    }

    // The agent takes an error for "locked, or nobody is logged in".
    _checkLock() {
        const controller = Main.screensaverController;
        if (controller ? controller.active || controller.locked : this._isLocked)
            throw new Error('The screen is locked');
    }

    // ---- For the agent ----

    // The names of the open apps' files.
    Running() {
        this._checkLock();
        return this._system.get_running().map(fileOf);
    }

    Front() {
        this._checkLock();
        return this.front();
    }

    // False if there is no such app.
    Open(id) {
        this._checkLock();
        const app = this._system.lookup_app(id) || this._system.lookup_app(`${id}:flatpak`);
        if (!app)
            return false;

        // In front already? Then go to its next window.
        if (this.front() === id && this._goToNext(false))
            return true;

        // The window that was used last comes first.
        const [window] = app.get_windows();
        if (window)
            Main.activateWindow(window);
        else
            app.open_new_window(-1);
        return true;
    }

    NextWindow(apps, backwards) {
        this._checkLock();
        return apps.includes(this.front()) && this._goToNext(backwards);
    }

    // As politely as its own close button: the app can still ask to save something.
    CloseWindow(apps) {
        this._checkLock();
        if (!apps.includes(this.front()))
            return false;
        global.display.focus_window.delete(global.get_current_time());
        return true;
    }

    Press(apps, key) {
        this._checkLock();
        if (!Object.prototype.hasOwnProperty.call(KEYS, key) || !apps.includes(this.front()))
            return false;
        this.pressKeys(KEYS[key]);
        return true;
    }

    // Letters, numbers and signs. Enter and the like have their own names above.
    Type(apps, text) {
        this._checkLock();
        if (/\p{C}/u.test(text) || !apps.includes(this.front()))
            return false;
        for (const letter of text)
            this.pressKeys([Clutter.unicode_to_keysym(letter.codePointAt(0))]);
        return true;
    }

    Point(apps, steps) {
        this._checkLock();
        return this._mouse.run(apps, steps);
    }

    // ---- For ourselves ----

    // The app in front, or nothing. Cinnamon's own menus and questions, such as one for a
    // password, count as nothing.
    front() {
        return this.isCovered() ? '' : fileOf(this._tracker.focus_app);
    }

    appOf(window) {
        return this._tracker.get_window_app(window);
    }

    isCovered() {
        return Main.overview.visible || Main.expo.visible ||
            Main.modalCount > (this.hasWindowMenu() ? 1 : 0);
    }

    // The menu that a right-click on a title bar opens. Cinnamon draws it, but it's about the
    // window in front. Without this, nobody could close it from afar.
    hasWindowMenu() {
        return Main.uiGroup.get_children().some(actor =>
            actor.visible && actor instanceof St.Widget && actor.has_style_class_name('window-menu'));
    }

    // Always in the same order, so that going on leads past all of them.
    _goToNext(backwards) {
        const windows = this._tracker.focus_app.get_windows()
            .filter(window => !window.is_skip_taskbar())
            .sort((a, b) => a.get_stable_sequence() - b.get_stable_sequence());
        const now = windows.indexOf(global.display.focus_window);
        const next = windows[(now + (backwards ? -1 : 1) + windows.length) % windows.length];
        if (next)
            Main.activateWindow(next);
        return true;
    }

    pressKeys(keys) {
        const notify = (key, state) =>
            this._keyboard.notify_keyval(GLib.get_monotonic_time(), key, state);
        keys.forEach(key => notify(key, Clutter.KeyState.PRESSED));
        [...keys].reverse().forEach(key => notify(key, Clutter.KeyState.RELEASED));
    }
}

let apps = null;
let object = null;
let name = 0;

function init() {
}

function enable() {
    apps = new Apps();
    object = Gio.DBusExportedObject.wrapJSObject(INTERFACE, apps);
    object.export(Gio.DBus.session, PATH);
    name = Gio.bus_own_name_on_connection(
        Gio.DBus.session, NAME, Gio.BusNameOwnerFlags.NONE, null, null);
}

function disable() {
    Gio.bus_unown_name(name);
    object.unexport();
    apps.destroy();
    apps = null;
    object = null;
}
