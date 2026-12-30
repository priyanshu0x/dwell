"""Run with /usr/bin/python3 tests/gnome_shortcuts.py. Never use the desktop bus."""
import os
import runpy
import unittest
from pathlib import Path

os.environ['GSETTINGS_BACKEND'] = 'memory'
os.environ['DBUS_SESSION_BUS_ADDRESS'] = 'unix:path=/dev/null'
bridge = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'src/unix/gnome_shortcuts.py'))
GLib = bridge['GLib']
replace = bridge['replace']
KEY = '<Control><Alt>space'
OTHER = '<Control><Shift>d'


class Shortcuts(unittest.TestCase):
    def setUp(self):
        registry = bridge['settings'](bridge['GLOBAL'])
        if not registry:
            self.skipTest("GNOME global shortcut schema unavailable")
        registry.set_strv('applications', ['other', 'dwell'])
        self.stores = dict(bridge['applications']())
        for name, store in self.stores.items():
            store.set_value('shortcuts', GLib.Variant('a(sa{sv})', [
                (name, {'shortcuts': GLib.Variant('as', [KEY, OTHER]),
                        'description': GLib.Variant('s', 'Example'),
                        'extra': GLib.Variant('u', 7)}),
                ('music', {'shortcuts': GLib.Variant('as', ['<Alt>m'])})
            ]))
        self.before = self.stores['other'].get_value('shortcuts')
        self.calls = []
        bridge["Gio"].bus_get_sync = lambda *args: None
        replace.__globals__['rebind'] = lambda bus, name, value: self.calls.append(name)
        self.matches = [(KEY, 'other', 'other')]
        self.approved = (KEY, 'dwell')

    def test_only_one_key_removed(self):
        replace(self.matches, self.approved)
        self.assertEqual(self.calls, ['other', 'dwell'])
        after = self.stores['other'].get_value('shortcuts')
        self.assertEqual(after.unpack()[0][1]['shortcuts'], [OTHER])
        self.assertTrue(after.get_child_value(1).equal(self.before.get_child_value(1)))
        self.assertIn('uint32 7', after.print_(True))
        self.assertNotIn((KEY, 'other', 'other'), list(bridge['scan']()))

    def test_rollback_if_rebind_fails(self):
        def rebind(bus, name, value):
            if name == 'dwell':
                raise RuntimeError('failed')
        replace.__globals__['rebind'] = rebind
        with self.assertRaises(RuntimeError):
            replace(self.matches, self.approved)
        self.assertTrue(self.before.equal(self.stores['other'].get_value('shortcuts')))

    def test_stale_approval(self):
        with self.assertRaises(RuntimeError):
            replace(self.matches, ('<Alt>a', 'dwell'))
        self.assertTrue(self.before.equal(self.stores['other'].get_value('shortcuts')))


if __name__ == '__main__':
    unittest.main()
