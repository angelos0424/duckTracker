"""Disposable X11 smoke helper; run with system Python (dbus-python)."""
import json, os, sys
from pathlib import Path
import dbus
assert os.environ['DUCKTRACKER_DISPOSABLE_X11']=='1'
item=[v for k,v in map(json.loads,Path(sys.argv[1]).read_text().splitlines()) if k=='registered'][-1]
p=dbus.Interface(dbus.SessionBus().get_object(item,'/MenuBar'),'com.canonical.dbusmenu')
_,tree=p.GetLayout(0,-1,[])
entries={str(r[1]['label']):int(r[0]) for r in tree[2]}
if len(sys.argv)==2:print(json.dumps(list(entries)))
else:p.Event(entries[sys.argv[2]],'clicked',dbus.Int32(0,variant_level=1),dbus.UInt32(0))
