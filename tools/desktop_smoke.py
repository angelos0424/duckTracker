#!/usr/bin/env python3
"""Real release binary only. Requires private Xvfb (1152x800), private session bus,
Pillow + tkinter, /usr/bin/python3 with dbus/gi and XTest. No personal data/network.
Usage: DUCKTRACKER_DISPOSABLE_X11=1 python tools/desktop_smoke.py BIN NEW_EVIDENCE_DIR
"""
import ctypes as c, ctypes.util, os, time, sys, sqlite3, tempfile, subprocess as sp, json, tkinter as tk, shutil, urllib.request, urllib.error, socket,re
from pathlib import Path
from PIL import ImageGrab
assert os.environ.get('DUCKTRACKER_DISPOSABLE_X11')=='1' and os.environ.get('DBUS_SESSION_BUS_ADDRESS')
assert '0 children.' in sp.check_output(['xwininfo','-root','-tree'],text=True)
root=Path(__file__).resolve().parents[1];binary=Path(sys.argv[1]).resolve();out=Path(sys.argv[2]).resolve();out.mkdir(exist_ok=False)
x=c.CDLL(ctypes.util.find_library('X11'));xt=c.CDLL(ctypes.util.find_library('Xtst'))
def sig(lib,name,result,*args):
    f=getattr(lib,name);f.restype=result;f.argtypes=args;return f
P=c.c_void_p;I=c.c_int;U=c.c_ulong;S=c.c_char_p
sig(x,'XOpenDisplay',P,S);d=x.XOpenDisplay(None);assert d
sig(x,'XSync',I,P,I);sig(x,'XSetInputFocus',I,P,U,I,U);sig(x,'XStringToKeysym',U,S);sig(x,'XKeysymToKeycode',c.c_uint,P,U)
sig(xt,'XTestFakeMotionEvent',I,P,I,I,I,U);sig(xt,'XTestFakeButtonEvent',I,P,c.c_uint,I,U);sig(xt,'XTestFakeKeyEvent',I,P,c.c_uint,I,U)
def click(a,b):
    assert xt.XTestFakeMotionEvent(d,-1,a,b,0);x.XSync(d,0);time.sleep(.07)
    for v in (1,0):assert xt.XTestFakeButtonEvent(d,1,v,0);x.XSync(d,0);time.sleep(.07)
    time.sleep(.12)
def key(k,down):assert xt.XTestFakeKeyEvent(d,x.XKeysymToKeycode(d,x.XStringToKeysym(k.encode())),down,0);x.XSync(d,0)
def replace(pt,value):
    click(*pt);key('Control_L',1);key('a',1);key('a',0);key('Control_L',0)
    for ch in value:key(ch,1);key(ch,0)
    time.sleep(.15)
def snap(name):ImageGrab.grab(xdisplay=os.environ['DISPLAY']).save(out/(name+'.png'))
def wait(f,limit=8):
    until=time.monotonic()+limit
    while time.monotonic()<until:
        v=f()
        if v:return v
        time.sleep(.045)
    raise AssertionError('timed out: '+str(f))
def win():
    ids=re.findall(r'(0x[\da-f]+) "duckTracker"', sp.check_output(['xwininfo','-root','-tree'],text=True));assert len(ids)<=1;return ids[0] if ids else None
def mapped(w):return 'Map State: IsViewable' in sp.check_output(['xwininfo','-id',w],text=True)
with tempfile.TemporaryDirectory() as t, (out/'app.log').open('w') as log:
    h=Path(t);profile=h/'profile';tool=h/'yt-dlp';original=(root/'crates/download-engine/tests/fake_yt_dlp.py').read_text();tool.write_text(original.replace('args = sys.argv[1:]',"args = sys.argv[1:]\nif args == ['--ignore-config','--version']:\n    print('2026.01.01'); sys.exit(0)"));tool.chmod(0o700)
    env=dict(os.environ,HOME=t,XDG_CONFIG_HOME=t+'/config',XDG_DATA_HOME=t+'/data',DUCKTRACKER_YT_DLP=str(tool),HTTPS_PROXY='http://127.0.0.1:1',https_proxy='http://127.0.0.1:1',NO_PROXY='127.0.0.1',no_proxy='127.0.0.1');env.pop('WAYLAND_DISPLAY',None)
    def launch():return sp.Popen([binary,'--profile',profile],env=env,stdout=log,stderr=sp.STDOUT)
    host=sp.Popen(['/usr/bin/python3',root/'crates/desktop-shell/tests/bus_host.py',h],env=env,stdout=log,stderr=sp.STDOUT);app=None
    def calls(k):return [v for a,v in map(json.loads,(h/'calls').read_text().splitlines()) if k==a] if (h/'calls').exists() else []
    def menu(*args):return sp.check_output(['/usr/bin/python3',root/'tools/tray_menu.py',h/'calls',*args],text=True)
    try:
        wait(lambda:(h/'ready').exists());app=launch();w=wait(win);wait(lambda:mapped(w));wait(lambda:calls('registered'));wait(lambda:'Server off' in menu());print('registered',flush=True)
        x.XSetInputFocus(d,int(w,16),2,0);x.XSync(d,0);time.sleep(.4);snap('01-downloads');click(956,32);time.sleep(.4);snap('02-settings');
        # Select the test folder, then cancel a second selection; the persisted choice must survive.
        click(945,197);wait(lambda:len(calls('picker'))==1);(h/'cancel').touch();click(945,197);wait(lambda:len(calls('picker'))==2)
        click(255,563);time.sleep(.35);snap('03-update-offline');
        with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
        ext='abcdefghijklmnopabcdefghijklmnop';replace((170,452),str(port));replace((300,412),ext)
        db=sqlite3.connect(profile/'history.sqlite3');cfg=lambda:json.loads(db.execute("select value from settings where key='app_settings'").fetchone()[0]);
        click(76,685);snap('04-confirm');click(44,204);assert db.execute('select count(*) from bridge_config').fetchone()[0]==0
        click(76,685);click(125,204);time.sleep(.4);snap('05-applied');wait(lambda:db.execute('select extension_id from bridge_config').fetchone()==(ext,));assert cfg()['httpPort']==port and cfg()['downloadPath']==t
        wait(lambda:f'127.0.0.1:{port}' in menu());print('PASS settings apply, folder selection and cancelled second pick, live server + tray status',flush=True)
        # The one-time code is consumed only via the real Copy button. Never capture it.
        cb=tk.Tk();cb.withdraw();cb.update();x.XSetInputFocus(d,int(w,16),2,0);x.XSync(d,0)
        def post(path,body,token=None):
            origin='chrome-extension://'+ext;headers={'Content-Type':'application/json','Origin':origin,'X-DuckTracker-Client':origin}
            if token:headers['Authorization']='Bearer '+token
            req=urllib.request.Request(f'http://127.0.0.1:{port}/'+path,data=json.dumps(body).encode(),headers=headers);return json.load(urllib.request.urlopen(req,timeout=2))
        def pair():
            click(308,484);click(66,521);pump();code=cb.clipboard_get();assert len(code)==64
            return post('pair',{'code':code})['token']
        def clipboard(value):cb.clipboard_clear();cb.clipboard_append(value);cb.update()
        def pump():
            for _ in range(16):cb.update();time.sleep(.02)
        token=pair();click(856,32);mixed='https://www.youtube.com/watch?v=AAAAAAAAAAA&list=PL-context';clipboard(mixed);click(76,115);pump();click(836,115);assert db.execute('select count(*) from downloads').fetchone()==(0,)
        (h/'AAAAAAAAAAA.mode').write_text('hold');click(76,115);pump();click(952,115);wait(lambda:(h/'AAAAAAAAAAA.ready').exists());row=post('download',{'url':mixed,'urlId':'AAAAAAAAAAA'},token);assert row['status']=='downloading';
        menu('Restart');
        def refused():
            try:post('downloads',{},token);return False
            except urllib.error.HTTPError as ex:assert ex.code==401;return True
        wait(refused);assert app.poll() is None and win()==w and (h/'AAAAAAAAAAA.ready').exists();time.sleep(.6);click(956,33);time.sleep(.3);snap('before-repair');token=pair();click(855,32);assert post('downloads',{},token)[0]['attempt']==row['attempt'];(h/'AAAAAAAAAAA.release').touch()
        wait(lambda:post('downloads',{},token)[0]['status']=='completed');wait(lambda:len(calls('notify'))==1);assert calls('notify')==[['duckTracker','duckTracker','Download completed.']];assert len((h/'AAAAAAAAAAA.runs').read_text().splitlines())==1
        completed=db.execute('select file_path from downloads where url_id=?',('AAAAAAAAAAA',)).fetchone()[0];assert Path(completed).read_bytes()==b'synthetic merged fixture'; assert post('download',{'url':mixed,'urlId':'AAAAAAAAAAA'},token)['status']=='completed';time.sleep(.3);snap('06-completed');
        print('PASS clipboard prefill + cancel, UI submit and paired duplicate; tray restarts server on same port, invalidates credential, retains active attempt, publishes once',flush=True)
        click(947,319);time.sleep(.2);snap('07-details');
        click(67,425);wait(lambda:calls('uri')==['https://www.youtube.com/watch?v=AAAAAAAAAAA']);click(174,425);wait(lambda:calls('media')==['synthetic merged fixture']);click(83,460);snap('08-delete-confirm');click(204,635);wait(lambda:db.execute("select count(*) from downloads where url_id='AAAAAAAAAAA'").fetchone()==(0,));assert Path(completed).read_bytes()==b'synthetic merged fixture'
        # A host on a private display can issue the same close protocol as a WM.
        def close_request():
            class ClientMsg(c.Structure):_fields_=[('type',I),('serial',U),('send_event',I),('display',P),('window',U),('message_type',U),('format',I),('data',c.c_long*5)]
            class XEvent(c.Union):_fields_=[('client',ClientMsg),('pad',c.c_long*24)]
            atom=sig(x,'XInternAtom',U,P,S,I);send=sig(x,'XSendEvent',I,P,U,I,c.c_long,c.POINTER(XEvent));ev=XEvent();ev.client=ClientMsg(33,0,1,d,int(w,16),atom(d,b'WM_PROTOCOLS',0),32,(c.c_long*5)(atom(d,b'WM_DELETE_WINDOW',0),0,0,0,0));assert send(d,int(w,16),0,0,c.byref(ev));x.XSync(d,0)
        def checked_activation():
            with (out/'focus-events.log').open('w') as f:
                listener=sp.Popen(['stdbuf','-oL','xev','-root','-event','substructure','-event','property'],stdout=f,stderr=sp.DEVNULL)
                try:
                    def ready():
                        sp.check_call(['xprop','-root','-f','_DUCK_TEST_READY','8s','-set','_DUCK_TEST_READY','ready']);return '_DUCK_TEST_READY' in (out/'focus-events.log').read_text()
                    wait(ready);offset=f.tell();sp.run([binary,'--profile',profile],env=env,timeout=5,check=True);assert win()==w and mapped(w);wait(lambda:re.search(r'window '+re.escape(w)+r',\s+message_type .*\(_NET_ACTIVE_WINDOW\)',(out/'focus-events.log').read_text()[offset:]))
                finally:listener.terminate();listener.wait(timeout=3)
            x.XSetInputFocus(d,int(w,16),2,0);x.XSync(d,0)
        menu('Hide');wait(lambda:not mapped(w));menu('Show');wait(lambda:mapped(w));close_request();wait(lambda:not mapped(w));checked_activation();print('PASS same window activation with focus request, hide/show and WM close to tray',flush=True)
        # Simulate the WM publishing its minimized state, then observe iced hide the window.
        sp.check_call(['xprop','-id',w,'-f','_NET_WM_STATE','32a','-set','_NET_WM_STATE','_NET_WM_STATE_HIDDEN']);wait(lambda:not mapped(w));sp.check_call(['xprop','-id',w,'-remove','_NET_WM_STATE']);menu('Show');wait(lambda:mapped(w));time.sleep(.45)
        (h/'BBBBBBBBBBB.mode').write_text('exit');post('download',{'url':'https://youtu.be/BBBBBBBBBBB','urlId':'BBBBBBBBBBB'},token);wait(lambda:len(calls('notify'))==2);assert calls('notify')[1]==['duckTracker','duckTracker','Download failed. See Downloads for details.'];click(958,32);click(395,158);click(233,158);click(182,158);time.sleep(.2);snap('09-language-choice');click(150,211);time.sleep(.2);snap('10-settings-ko');click(67,685);time.sleep(.2);snap('11-apply-ko');click(105,232);time.sleep(.3);wait(lambda:cfg()['language']=='ko' and not cfg()['minimizeToTray'] and not cfg()['showNotifications']);
        (h/'CCCCCCCCCCC.mode').write_text('exit');post('download',{'url':'https://youtu.be/CCCCCCCCCCC','urlId':'CCCCCCCCCCC'},token);wait(lambda:db.execute("select status from downloads where url_id='CCCCCCCCCCC'").fetchone()==('failed',));time.sleep(.4);assert len(calls('notify'))==2
        close_request();time.sleep(.3);snap('12-quit-ko');assert mapped(w) and app.poll() is None
        click(54,158);assert app.poll() is None;close_request();time.sleep(.3);click(140,158);assert app.wait(timeout=7)==0;wait(lambda:not win());assert len(calls('registered'))==1
        app=launch();w=wait(win);wait(lambda:mapped(w));time.sleep(.6);assert len(calls('registered'))==1 and len(calls('notify'))==2; x.XSetInputFocus(d,int(w,16),2,0);x.XSync(d,0);click(957,32);time.sleep(.3);snap('13-restored-preferences');assert cfg()['language']=='ko'
        click(162,689);click(39,232);assert cfg()['language']=='ko';click(162,689);click(122,232);wait(lambda:cfg()['language']=='en' and cfg()['minimizeToTray'] and cfg()['showNotifications'] and cfg()['httpPort']==8080);wait(lambda:len(calls('registered'))==2 and 'Server off' in menu()); assert db.execute('select count(*) from downloads').fetchone()==(2,);assert db.execute('select count(*) from bridge_config').fetchone()==(0,)
        menu('Hide');wait(lambda:not mapped(w));(h/'offline').touch();wait(lambda:mapped(w));close_request();time.sleep(.4);click(66,157);assert app.poll() is None and mapped(w)
        print('PASS actual completed/failed notices, suppression + no history replay, URI/fd opens, confirmed row-only deletion, Korean persistence, confirmed defaults and disappearing host',flush=True)
        # A new launch with the host online verifies tray Quit -> cancel, then confirm.
        close_request();time.sleep(.3);click(181,157);assert app.wait(timeout=6)==0;(h/'offline').unlink();wait(lambda:not win());app=launch();w=wait(win);wait(lambda:len(calls('registered'))>=3);menu('Hide');wait(lambda:not mapped(w));menu('Quit');wait(lambda:mapped(w));time.sleep(.35);click(60,157);assert app.poll() is None;menu('Quit');time.sleep(.4);click(181,157);assert app.wait(timeout=6)==0;wait(lambda:not win());print('PASS tray Quit restores hidden window, cancellation keeps owner alive, confirmation exits cleanly',flush=True)

    except BaseException:
        # Pairing secrets may be visible on failure. Never persist that frame.
        raise
    finally:
        for p in (app,host):
            if p and p.poll() is None:p.terminate();p.wait(timeout=5)
