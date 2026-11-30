#!/usr/bin/env python3
"""Generate private, purpose-specific RADIUS runtime files; never change Wi-Fi.

The account-server receipt and selected-controller inventory are inputs. No
household address, account hostname, NAS address or provider subnet is a default.
OpenSSL owns certificate/key generation. Existing bundles are never overwritten.
"""
import argparse
import ipaddress
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
from authentik_setup import private_read


def write(path, text):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, 'w') as f:
        f.write(text)
        f.flush()
        os.fsync(f.fileno())


def run(argv):
    result = subprocess.run(argv, capture_output=True, timeout=45)
    if result.returncode:
        # OpenSSL's raw diagnostics may carry private filenames/material.
        raise RuntimeError('Wi-Fi certificate generation failed')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--runtime', type=Path, required=True)
    p.add_argument('--inventory', type=Path, required=True)
    p.add_argument('--directory', type=Path, required=True)
    p.add_argument('--listen-ip', required=True)
    p.add_argument('--server-name', required=True)
    p.add_argument('--network', required=True)
    p.add_argument('--image', required=True)
    args = p.parse_args()
    os.umask(0o077)
    runtime = json.loads(private_read(args.runtime))
    inventory = json.loads(private_read(args.inventory))
    listen = ipaddress.IPv4Address(args.listen_ip)
    if not listen.is_private or listen.is_loopback or listen.is_unspecified:
        raise RuntimeError('Choose the reviewed private LAN listening address')
    name = args.server_name.lower()
    if len(name) > 253 or '.' not in name or any(not re.fullmatch(r'[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?', label) for label in name.split('.')):
        raise RuntimeError('Choose the Wi-Fi server certificate DNS name')
    for value in (str(args.directory), args.network, args.image):
        if not re.fullmatch(r'[A-Za-z0-9_./:@-]+', value):
            raise RuntimeError('Runtime path, image or bridge name is invalid')
    if not args.directory.is_absolute():
        raise RuntimeError('Use an absolute private runtime directory')
    aps = inventory['access_points']
    if not aps or len(aps) > 128 or any(a.get('connected') is not True for a in aps):
        raise RuntimeError('Selected access points must be present and connected')
    addresses = [ipaddress.IPv4Address(a['address']) for a in aps]
    if len(set(addresses)) != len(addresses) or any(not a.is_private or a.is_loopback or a.is_unspecified for a in addresses):
        raise RuntimeError('Selected access points need distinct private NAS addresses')
    from urllib.parse import urlsplit
    origin = urlsplit(runtime['origin'])
    if origin.scheme != 'https' or not origin.hostname or origin.username or origin.password or origin.path not in ('','/') or origin.query or origin.fragment:
        raise RuntimeError('Account server must use verified HTTPS')
    for key in ('outpost_token', 'provider_secret'):
        if not re.fullmatch(r'[A-Za-z0-9_.-]{32,4096}', runtime[key]):
            raise RuntimeError('Account-server credential is invalid')
    args.directory.mkdir(mode=0o700, parents=False, exist_ok=False)
    generated = args.directory / 'generated'
    authority = args.directory / 'authority'
    generated.mkdir(mode=0o700)
    authority.mkdir(mode=0o700)
    parent=args.directory/'parent'
    parent.mkdir(mode=0o700)
    # 192 random bits encoded within UniFi gateway's 48-character limit.
    nas_secret = secrets.token_hex(24)
    write(args.directory / 'nas-secret', nas_secret)
    write(authority / 'key-password', secrets.token_hex(32))
    run(['openssl','genpkey','-algorithm','RSA','-pkeyopt','rsa_keygen_bits:3072','-aes-256-cbc',
         '-pass','file:'+str(authority/'key-password'),'-out',str(authority/'ca.key')])
    run(['openssl','req','-new','-x509','-sha256','-days','1825','-key',str(authority/'ca.key'),
         '-passin','file:'+str(authority/'key-password'),'-out',str(generated/'ca.pem'),
         '-subj','/CN=Vantyr Wi-Fi authority','-addext','basicConstraints=critical,CA:TRUE,pathlen:0',
         '-addext','keyUsage=critical,keyCertSign,cRLSign'])
    run(['openssl','req','-new','-newkey','rsa:2048','-nodes','-sha256','-keyout',str(generated/'server.key'),
         '-out',str(authority/'server.csr'),'-subj','/CN='+name])
    write(authority/'leaf.ext','basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:'+name+'\n')
    run(['openssl','x509','-req','-sha256','-days','90','-in',str(authority/'server.csr'),
         '-CA',str(generated/'ca.pem'),'-CAkey',str(authority/'ca.key'),'-passin','file:'+str(authority/'key-password'),
         '-set_serial','0x'+secrets.token_hex(16),'-extfile',str(authority/'leaf.ext'),'-out',str(generated/'server-chain.pem')])
    run(['openssl','verify','-purpose','sslserver','-verify_hostname',name,'-CAfile',str(generated/'ca.pem'),str(generated/'server-chain.pem')])
    write(generated/'nas-clients.conf',''.join(
        f'client vantyr_nas_{i} {{\n ipaddr = {ip}\n secret = "{nas_secret}"\n require_message_authenticator = yes\n limit_proxy_state = yes\n}}\n'
        for i,ip in enumerate(addresses)))
    write(generated/'provider.conf', 'home_server vantyr_provider {\n type = auth\n ipaddr = vantyr-radius-provider\n port = 1812\n secret = "'+runtime['provider_secret']+'"\n require_message_authenticator = yes\n response_window = 5\n zombie_period = 10\n revive_interval = 30\n}\n')
    write(args.directory/'provider.env','AUTHENTIK_HOST='+runtime['origin'].rstrip('/')+'/\nAUTHENTIK_INSECURE=false\nAUTHENTIK_LOG_LEVEL=info\nAUTHENTIK_TOKEN='+runtime['outpost_token']+'\n')
    write(args.directory/'compose.env','\n'.join([
        'VANTYR_RADIUS_PROVIDER_ENV='+str(args.directory/'provider.env'),
        'VANTYR_RADIUS_CONFIG_DIR='+str(generated),'VANTYR_RADIUS_LISTEN_IP='+str(listen),
        'VANTYR_RADIUS_NETWORK='+args.network,'VANTYR_RADIUS_IMAGE='+args.image])+'\n')
    metadata={'home':runtime['home'],'wifi_id':inventory['wifi_id'],'network_id':inventory['network_id'],
              'server_name':name,'listen_address':str(listen),'port':1812,'nas_addresses':[str(a) for a in addresses],
              'provider_id':runtime['provider_id'],'outpost_id':runtime['outpost_id'],
              'trust':'Wi-Fi authentication CA only; separate from web inspection',
              'wifi_changed':False,'renewal':'90-day leaf; renew with the same CA before expiry'}
    date=subprocess.check_output(['openssl','x509','-in',str(generated/'server-chain.pem'),'-noout','-enddate'],timeout=10).decode().strip().split('=',1)[1]
    import datetime as dt
    expires=dt.datetime.strptime(date,'%b %d %H:%M:%S %Y %Z').replace(tzinfo=dt.timezone.utc).isoformat()
    write(parent/'state.json',json.dumps({'version':1,'home_id':runtime['home'],
        'wifi_id':inventory['wifi_id'],'wifi_label':inventory['label'],'network_id':inventory['network_id'],'server_name':name,
        'listen_address':str(listen),'port':1812,'nas_addresses':[str(a) for a in addresses],
        'certificate_expires_at':expires,'ca_pem':(generated/'ca.pem').read_text(),'nas_secret':nas_secret},indent=2))
    write(args.directory/'metadata.json',json.dumps(metadata,indent=2))
    print(json.dumps(metadata,indent=2))


if __name__ == '__main__':
    try:
        main()
    except (RuntimeError,ValueError,KeyError) as error:
        print('Setup stopped: '+str(error),file=sys.stderr)
        sys.exit(1)
