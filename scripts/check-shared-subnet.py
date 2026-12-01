#!/usr/bin/env python3
"""Real shared-subnet traffic and DHCP, including a client on the modem's Wi-Fi side."""
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

ROOT=Path(__file__).resolve().parents[1]
spec=importlib.util.spec_from_file_location('rules',ROOT/'scripts/check-net-rules.py')
rules=importlib.util.module_from_spec(spec)
spec.loader.exec_module(rules)
sh,Ns,check=rules.sh,rules.Ns,rules.check
checklib=rules.checklib
WIFI_MAC='02:00:00:00:00:60'

def main():
    work=Path(tempfile.mkdtemp(prefix='beacon-shared-'))
    modem,ap,wifi,internet=Ns(),Ns(),Ns(),Ns()
    daemons=[]
    def inside(ns,*commands):
        for command in commands:
            r=ns.run(*command)
            if r.returncode:raise RuntimeError(r.stderr)
    def load_rules():
        # As beacond does: both tables, then bridged traffic kept out of the IP hooks.
        sh(rules.NFT,'-f',str(work/'out/beacon.nft'))
        sh(rules.NFT,'-f',str(work/'out/meter.nft'))
        for knob in ('bridge-nf-call-iptables','bridge-nf-call-ip6tables','bridge-nf-call-arptables'):
            p=Path('/proc/sys/net/bridge')/knob
            if p.exists():p.write_text('0')
    def pair(a,b,ns):
        sh('ip','link','add',a,'type','veth','peer','name',b)
        sh('ip','link','set',b,'netns',ns.pid)
    settings={'wan':{'iface':'wan0','mode':'shared','gateway':'10.10.10.1','ipv6':False},
        'lan':{'ifaces':['lan0'],'address':'10.10.10.254','prefix':24},
        'dhcp':{'start':'10.10.10.50','end':'10.10.10.240'},
        'dns':{'upstream':['203.0.113.1']}}
    try:
        (work/'settings.json').write_text(json.dumps(settings))
        sh('ip','link','add','br-lan','type','bridge')
        sh('ip','addr','add','10.10.10.254/24','dev','br-lan')
        pair('wan0','mhome',modem)
        pair('lan0','client',ap)
        for dev in ('wan0','lan0'):sh('ip','link','set',dev,'master','br-lan','up')
        sh(rules.BEACOND,'--data',str(work/'data'),'--render',str(work/'out'),'--config',str(work/'settings.json'))
        pair('mwifi','client',wifi)
        sh('ip','link','set','mwifi','netns',modem.pid)
        pair('uplink','isp',internet)
        sh('ip','link','set','uplink','netns',modem.pid)
        inside(modem,['ip','link','add','home','type','bridge'],
            ['ip','addr','add','10.10.10.1/24','dev','home'],
            ['ip','link','set','mhome','master','home','up'],
            ['ip','link','set','mwifi','master','home','up'],
            ['ip','link','set','home','up'],
            ['ip','addr','add','203.0.113.2/24','dev','uplink'],
            ['ip','link','set','uplink','up'])
        for ns,ip,mac in ((ap,'10.10.10.50','02:00:00:00:00:50'),(wifi,'10.10.10.60',WIFI_MAC)):
            inside(ns,['ip','link','set','lo','up'],['ip','link','set','client','address',mac],
                ['ip','addr','add',ip+'/24','dev','client'],['ip','link','set','client','up'],
                ['ip','route','add','default','via','10.10.10.254'])
        inside(internet,['ip','addr','add','203.0.113.1/24','dev','isp'],['ip','link','set','isp','up'])
        for dev in ('lo','br-lan'):sh('ip','link','set',dev,'up')
        sh('ip','route','add','default','via','10.10.10.1')
        Path('/proc/sys/net/ipv4/ip_forward').write_text('1')
        modem.py("open('/proc/sys/net/ipv4/ip_forward','w').write('1')")
        modem_nat='table ip modem {\n chain nat {\n type nat hook postrouting priority srcnat;\n oifname "uplink" masquerade\n }\n}\n'
        r=modem.run(rules.NFT,'-f','-',input=modem_nat)
        assert r.returncode==0,r.stderr
        load_rules()
        for ns,port in ((internet,'9000'),(ap,'8000')):
            server=ns.spawn(sys.executable,'-c',rules.SERVER,port)
            daemons.append(server);server.stdout.readline()
        check('AP-side client reaches internet through Beacon and the modem',rules.connect(ap,'203.0.113.1',9000)=='203.0.113.2')
        check('modem Wi-Fi-side client also reaches internet through Beacon',rules.connect(wifi,'203.0.113.1',9000)=='203.0.113.2')
        down,up=checklib.downloads(rules.NFT),checklib.uploads(rules.NFT)
        for label,mac in (('AP-side','02:00:00:00:00:50'),('modem Wi-Fi-side',WIFI_MAC)):
            check(label+' client downloads and uploads are counted by hardware address',down.get(mac,0)>0 and up.get(mac,0)>0,f'{down} {up}')
        line_down=checklib.counters(rules.NFT)['line_down']['bytes']
        check('the line total is the sum of what the devices downloaded',line_down==sum(down.values()),f'{line_down} {down}')
        check('both Wi-Fi sides communicate directly in one subnet',rules.connect(wifi,'10.10.10.50',8000)=='10.10.10.60')
        check('traffic between the two sides is not counted',checklib.downloads(rules.NFT)==down,f'{down} -> {checklib.downloads(rules.NFT)}')
        daemon=subprocess.Popen([rules.DNSMASQ,'--no-daemon','--conf-file='+str(work/'out/dnsmasq.conf')],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        daemons.append(daemon);time.sleep(.5)
        check('shared-subnet DNS starts and resolves the router',daemon.poll() is None and rules.dns('10.10.10.254','router.lan')=='10.10.10.254')
        dhcp=r'''
import socket,struct,random,json
s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM);s.setsockopt(socket.SOL_SOCKET,socket.SO_BROADCAST,1);s.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1);s.bind(('',68));s.settimeout(4)
mac=bytes.fromhex('DEVICE_MAC');xid=random.getrandbits(32)
p=struct.pack('!BBBBIHHIIII16s64s128s',1,1,6,0,xid,0,0x8000,0,0,0,0,mac+bytes(10),bytes(64),bytes(128))
p+=bytes.fromhex('63825363')+bytes([53,1,1,55,2,3,6,255]);s.sendto(p,('255.255.255.255',67))
while True:
 d,a=s.recvfrom(4096)
 if struct.unpack('!I',d[4:8])[0]!=xid:continue
 opts={};i=240
 while i<len(d) and d[i]!=255:
  key=d[i];i+=1
  if key==0:continue
  n=d[i];i+=1;opts[key]=d[i:i+n];i+=n
 print(json.dumps({'ip':socket.inet_ntoa(d[16:20]),'gateway':socket.inet_ntoa(opts[3][:4]),'dns':socket.inet_ntoa(opts[6][:4])}));break
'''
        for ns,label,mac in ((ap,'AP','020000000050'),(wifi,'modem Wi-Fi','020000000060')):
            reply=ns.py(dhcp.replace('DEVICE_MAC',mac),timeout=7)
            try:offer=json.loads(reply.stdout)
            except ValueError:offer={}
            check(label+' receives 10.10.10.x DHCP with Beacon as gateway and DNS',
                offer.get('ip','').startswith('10.10.10.') and offer.get('gateway')=='10.10.10.254' and offer.get('dns')=='10.10.10.254',reply.stderr)
        settings['devices']=[{'mac':WIFI_MAC,'blocked':True,'bed_from':'23:00','bed_to':'07:00'}]
        (work/'settings.json').write_text(json.dumps(settings))
        sh(rules.BEACOND,'--data',str(work/'data'),'--render',str(work/'out'),'--config',str(work/'settings.json'))
        load_rules()
        check('Beacon can block internet for a modem Wi-Fi-side device',rules.connect(wifi,'203.0.113.1',9000) is None)
        check('blocking internet preserves local access across the two Wi-Fi sides',rules.connect(wifi,'10.10.10.50',8000)=='10.10.10.60')
        # Limits, and every hold Beacon has, put on the modem itself: its
        # frames to the home network carry everyone's downloads, and must
        # never be held. Each device's default is 8 Mb/s, 1000 kB/s.
        modem_mac=json.loads(modem.run('ip','-j','link','show','home').stdout)[0]['address']
        settings['qos']={'default_limit_mbit':8}
        settings['devices']=[{'mac':modem_mac,'blocked':True,'limit_mbit':1,'hold':True,'bed_from':'23:00','bed_to':'07:00'}]
        (work/'settings.json').write_text(json.dumps(settings))
        sh(rules.BEACOND,'--data',str(work/'data'),'--render',str(work/'out'),'--config',str(work/'settings.json'))
        load_rules()
        server=internet.spawn(sys.executable,'-c',rules.FLOW,'9100')
        daemons.append(server);server.stdout.readline()
        rules.hold(str(work),paused=[modem_mac],slowed=[modem_mac])
        for label,ns in (('AP-side',ap),('modem Wi-Fi-side',wifi)):
            for way in ('down','up'):
                got=rules.speed(ns,way,'203.0.113.1',9100)
                check(f'with the modem blocked, limited, paused and slowed, a {label} client still gets the house default {way} ({got:.0f} kB/s)',rules.near(got,1000))
        check('and the modem still reaches the home network',rules.connect(modem,'10.10.10.50',8000)=='10.10.10.1')
        rules.hold(str(work),slowed=['02:00:00:00:00:50'])
        for way in ('down','up'):
            got=rules.speed(ap,way,'203.0.113.1',9100)
            check(f'a slowed device is held to 2 Mb/s {way} in a shared subnet ({got:.0f} kB/s)',rules.near(got,250))
        rules.hold(str(work))
        failed=rules.results.count(False)
        print(f'{len(rules.results)-failed} ok, {failed} fail')
        if failed:raise SystemExit(1)
    finally:
        for process in daemons:
            process.terminate();process.wait(timeout=4)
        for ns in (modem,ap,wifi,internet):ns.proc.kill()
        shutil.rmtree(work)

if __name__=='__main__':
    if os.environ.get('BEACON_IN_NS')!='1':
        os.execvpe('unshare',['unshare','-rn',sys.executable,__file__],dict(os.environ,BEACON_IN_NS='1'))
    main()
