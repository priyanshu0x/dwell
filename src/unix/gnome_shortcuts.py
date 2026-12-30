"""Optional GNOME bridge. Invoked with isolated system Python and PyGObject."""
import json
import re
import sys
from gi.repository import Gio, GLib

GLOBAL = 'org.gnome.settings-daemon.global-shortcuts'
MEDIA = 'org.gnome.settings-daemon.plugins.media-keys'
SCHEMAS = Gio.SettingsSchemaSource.get_default()


def settings(name, path=None):
    schema = SCHEMAS.lookup(name, True)
    return Gio.Settings.new_full(schema, None, path) if schema else None


def applications():
    registry = settings(GLOBAL)
    if not registry:
        return
    for app in registry.get_strv('applications'):
        if not re.fullmatch(r'[a-zA-Z0-9._-]+', app):
            continue
        store = settings(GLOBAL + '.application', registry.props.path + app + '/')
        if store:
            yield app, store


def scan():
    for app, store in applications():
        for ident, props in store.get_value('shortcuts').unpack():
            for key in props.get('shortcuts', []):
                yield key, app, ident

    for name in ('org.gnome.desktop.wm.keybindings', 'org.gnome.shell.keybindings',
                 'org.gnome.mutter.keybindings', MEDIA):
        store = settings(name)
        if not store:
            continue
        for action in store.props.settings_schema.list_keys():
            value = store.get_value(action)
            if value.get_type_string() == 'as' and action != 'custom-keybindings':
                for key in value.unpack():
                    yield key, '', 'GNOME — ' + action.replace('-', ' ')
        if name == MEDIA:
            for path in store.get_strv('custom-keybindings'):
                custom = settings(MEDIA + '.custom-keybinding', path)
                if custom:
                    yield custom.get_string('binding'), '', custom.get_string('name') or 'Custom shortcut'


def remove_matching(value, wanted):
    # Keep variant types, unknown properties, other actions and alternate keys.
    rows = []
    for i in range(value.n_children()):
        row = value.get_child_value(i)
        ident = row.get_child_value(0).get_string()
        fields = row.get_child_value(1)
        props = {name: fields.lookup_value(name, None) for name in fields.keys()}
        if 'shortcuts' in props:
            keys = props['shortcuts'].unpack()
            props['shortcuts'] = GLib.Variant('as', [k for k in keys if (k, ident) not in wanted])
        rows.append((ident, props))
    return GLib.Variant('a(sa{sv})', rows)


def rebind(bus, app, value):
    args = GLib.Variant.new_tuple(GLib.Variant('s', app), value)
    bus.call_sync('org.freedesktop.impl.portal.desktop.gnome', '/org/gnome/globalshortcuts',
                  'org.gnome.GlobalShortcutsRebind', 'RebindShortcuts', args, None,
                  Gio.DBusCallFlags.NONE, 4000, None)


def replace(matches, approved):
    apps = dict(applications())
    own = apps['dwell'].get_value('shortcuts')
    # A user can change the shortcut while the confirmation is open.
    own_keys = {(k, ident) for ident, props in own.unpack() for k in props.get('shortcuts', [])}
    if tuple(approved) not in own_keys:
        raise RuntimeError('No active Dwell shortcut')
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    changes = []
    for app in {app for _, app, _ in matches}:
        if not app or app == 'dwell':
            raise ValueError('Expected another application')
        store = apps[app]
        before = store.get_value('shortcuts')
        after = remove_matching(before, {(k, i) for k, a, i in matches if a == app})
        if not before.equal(after):
            changes.append((app, store, before, after))
    applied = []
    try:
        for app, store, before, after in changes:
            if not store.get_value('shortcuts').equal(before) or not store.set_value('shortcuts', after):
                raise RuntimeError('Shortcut changed or locked')
            applied.append((app, store, before, after))
            Gio.Settings.sync()
            rebind(bus, app, after)
        if applied:
            if not apps['dwell'].get_value('shortcuts').equal(own):
                raise RuntimeError('Dwell shortcut changed')
            rebind(bus, 'dwell', own)
    except Exception:
        for app, store, before, after in reversed(applied):
            if store.get_value('shortcuts').equal(after):
                store.set_value('shortcuts', before)
                Gio.Settings.sync()
                try:
                    rebind(bus, app, before)
                except GLib.Error:
                    pass
        raise


if __name__ == '__main__':
    if len(sys.argv) == 1:
        print(json.dumps(list(scan())))
    else:
        replace(*json.loads(sys.argv[1]))
