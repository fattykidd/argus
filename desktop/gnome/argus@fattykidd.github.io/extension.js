// Opens apps for the Argus agent, and brings them to the front.
//
// GNOME doesn't let programs outside the shell take the focus, so this part has to live inside
// it. It can do two things: say which apps are open, and open one. It doesn't see what is in
// their windows, and it's off while the screen is locked.

import Gio from 'gi://Gio';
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
    <method name="Open">
      <arg type="s" direction="in" name="app"/>
      <arg type="b" direction="out" name="found"/>
    </method>
  </interface>
</node>`;

class Apps {
    _system = Shell.AppSystem.get_default();

    // The names of the open apps' files, such as "org.gnome.Nautilus.desktop".
    Running() {
        return this._system.get_running().map(app => app.get_id());
    }

    // False if there is no such app.
    Open(id) {
        const app = this._system.lookup_app(id);
        if (!app)
            return false;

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
