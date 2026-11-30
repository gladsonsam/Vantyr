#!/usr/bin/env python3
"""Prepare a separate Authentik Wi-Fi application using its normal API.

Existing login flows, groups, users and applications are never edited. Run
`prepare`, review its output, then explicitly apply that saved review. Secrets
stay in the private setup directory; the admin token is read from a private file
and never saved by this tool. The outpost receives Authentik's own scoped token.
This deployment adapter does not switch Wi-Fi or enroll a person's device.
"""
import argparse
import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import secrets
import ssl
import stat
import urllib.error
import urllib.parse
import urllib.request
import uuid

LIMIT = 2 * 1024 * 1024
SUPPORTED_STAGES = {
    'authentik_stages_identification.identificationstage',
    'authentik_stages_password.passwordstage',
    'authentik_stages_authenticator_validate.authenticatorvalidatestage',
    'authentik_stages_user_login.userloginstage',
    'authentik_stages_user_logout.userlogoutstage',
    'authentik_stages_deny.denystage',
}


def canonical(v):
    return json.dumps(v, sort_keys=True, separators=(',', ':'))


def digest(v):
    return hashlib.sha256(canonical(v).encode()).hexdigest()


def private_read(path):
    path = Path(path)
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, 'rb') as f:
        mode = os.fstat(f.fileno())
        if (not stat.S_ISREG(mode.st_mode) or mode.st_mode & 0o077
                or mode.st_uid != os.getuid()):
            raise RuntimeError('Setup input must be an owned private regular file')
        raw = f.read(LIMIT + 1)
    if len(raw) > LIMIT:
        raise RuntimeError('Setup input exceeds its limit')
    return raw


def save(path, value):
    path = Path(path)
    temp = path.with_suffix('.pending')
    with os.fdopen(os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600), 'w') as f:
        json.dump(value, f, indent=2)
        f.flush()
        os.fsync(f.fileno())
    os.replace(temp, path)
    fd = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


class Api:
    def __init__(self, origin, token_file):
        url = urllib.parse.urlsplit(origin)
        if (url.scheme != 'https' or not url.hostname or url.username or url.password
                or url.path not in ('', '/') or url.query or url.fragment):
            raise RuntimeError('Use the verified HTTPS origin of the account server')
        self.origin = urllib.parse.urlunsplit(('https', url.netloc, '', '', ''))
        self.token = private_read(token_file).decode().strip()
        if not self.token or any(c.isspace() for c in self.token):
            raise RuntimeError('Invalid API token')
        self.client = urllib.request.build_opener(
            urllib.request.ProxyHandler({}), NoRedirect,
            urllib.request.HTTPSHandler(context=ssl.create_default_context()))

    def call(self, path, method='GET', body=None):
        if not path.startswith('/api/v3/') or '..' in path or '://' in path:
            raise RuntimeError('Invalid account-server API path')
        request = urllib.request.Request(self.origin + path,
            data=None if body is None else canonical(body).encode(), method=method,
            headers={'Authorization': 'Bearer ' + self.token,
                     'Accept': 'application/json', 'Content-Type': 'application/json'})
        try:
            with self.client.open(request, timeout=20) as response:
                raw = response.read(LIMIT + 1)
                if len(raw) > LIMIT:
                    raise RuntimeError('Account-server response exceeds its limit')
                return json.loads(raw) if raw else None
        except urllib.error.HTTPError as error:
            # Response bodies can contain passwords or private provider details.
            raise RuntimeError('Account-server request failed: HTTP ' + str(error.code)) from None
        except (urllib.error.URLError, TimeoutError):
            raise RuntimeError('Verified account-server connection failed') from None

    def rows(self, path):
        value = self.call(path + ('&' if '?' in path else '?') + 'page_size=100')
        pages = value.get('pagination', {})
        rows = value.get('results')
        if not isinstance(rows, list) or len(rows) > 100 or pages.get('next', 0):
            raise RuntimeError('Account-server inventory is incomplete; narrow the selection')
        return rows


def one(rows):
    if len(rows) != 1:
        raise RuntimeError('Choose exactly one account-server resource')
    return rows[0]


def source(api, app_slug, flow_slug):
    app = api.call('/api/v3/core/applications/' + urllib.parse.quote(app_slug, safe='') + '/')
    flow = one([r for r in api.rows('/api/v3/flows/instances/?slug=' + urllib.parse.quote(flow_slug, safe='')) if r.get('slug') == flow_slug])
    stages = api.rows('/api/v3/flows/bindings/?target=' + flow['pk'])
    kinds = {r.get('stage_obj', {}).get('meta_model_name') for r in stages}
    if (not kinds <= SUPPORTED_STAGES
            or 'authentik_stages_password.passwordstage' not in kinds
            or 'authentik_stages_identification.identificationstage' not in kinds):
        raise RuntimeError('This authentication flow is not supported for password Wi-Fi')
    if flow['designation'] not in ('authentication', 'authorization'):
        raise RuntimeError('Choose a supported authentication flow')
    bindings = api.rows('/api/v3/policies/bindings/?target=' + app['pk'])
    if not bindings or len(bindings) > 32 or any(
            not r.get('enabled') or not r.get('group') or r.get('user') or r.get('policy')
            or r.get('negate') for r in bindings):
        raise RuntimeError('Wi-Fi setup currently supports explicit positive account-group access only')
    groups = [{k: r[k] for k in ('group', 'order', 'enabled', 'negate', 'timeout') if k in r}
              for r in bindings]
    invalidation = one(api.rows('/api/v3/flows/instances/?slug=default-invalidation-flow'))
    # The complete existing flow and bindings are pinned privately. No MFA stage
    # or conditional binding is removed to make a Wi-Fi test pass.
    return {'application': {k: app[k] for k in ('pk', 'slug', 'policy_engine_mode')},
            'flow': flow['pk'], 'invalidation': invalidation['pk'], 'groups': groups,
            'fingerprint': digest((app, flow, stages, bindings, invalidation))}


def prepare(api, args, directory):
    home = str(uuid.UUID(args.home))
    src = source(api, args.application, args.flow)
    slug = 'vantyr-wifi-' + home.replace('-', '')[:16]
    if any(r.get('slug') == slug for r in api.rows('/api/v3/core/applications/?slug=' + slug)):
        raise RuntimeError('A Wi-Fi application already exists; use its saved receipt')
    if any(r.get('name', '').casefold() == slug.casefold() for r in api.rows('/api/v3/providers/radius/?name__iexact=' + urllib.parse.quote(slug))):
        raise RuntimeError('A Wi-Fi provider already exists; do not adopt it by name')
    config = api.call('/api/v3/outposts/instances/default_settings/')['config']
    config.update({'authentik_host': api.origin + '/', 'authentik_host_insecure': False,
                   'docker_map_ports': False, 'log_level': 'info'})
    # Only the private Docker bridge carrying the EAP adapter may reach the PAP
    # provider. Never default to Authentik's 0.0.0.0/0 client_networks.
    import ipaddress
    network = ipaddress.ip_network(args.provider_network, strict=True)
    if network.version != 4 or not network.is_private or network.prefixlen < 16:
        raise RuntimeError('Use the exact private provider bridge subnet, /16 or smaller')
    plan = {'version': 1, 'origin': api.origin, 'home': home, 'slug': slug,
            'source_application': args.application, 'source_flow': args.flow,
            'source': src, 'created_at': dt.datetime.now(dt.timezone.utc).isoformat(),
            'provider_network': str(network), 'outpost_config': config,
            'provider_secret': secrets.token_hex(32)}
    save(directory / 'plan.json', plan)
    print(json.dumps({'application': slug, 'authentication_flow': args.flow,
        'access': 'same explicit groups as ' + args.application,
        'groups': len(src['groups']), 'provider_network': str(network),
        'effects': ['Create a separate Wi-Fi RADIUS provider and application',
                    'Copy the existing application group access without editing those groups',
                    'Create an outpost with its own scoped service credential; no auto-deployment'],
        'unchanged': 'Existing login flows, MFA rules, users, applications and Wi-Fi',
        'review': str(directory / 'plan.json')}, indent=2))


def apply(api, directory):
    plan = json.loads(private_read(directory / 'plan.json'))
    if plan['version'] != 1 or plan['origin'] != api.origin:
        raise RuntimeError('Review belongs to a different account server')
    age = dt.datetime.now(dt.timezone.utc) - dt.datetime.fromisoformat(plan['created_at'])
    if not 0 <= age.total_seconds() < 600:
        raise RuntimeError('Account-server review expired')
    current = source(api, plan['source_application'], plan['source_flow'])
    if current != plan['source']:
        raise RuntimeError('Account-server settings changed; prepare a fresh review')
    receipt_file = directory / 'receipt.json'
    if receipt_file.exists():
        raise RuntimeError('This review already started; inspect its receipt instead of repeating writes')
    receipt = {'origin': api.origin, 'home': plan['home'], 'slug': plan['slug'],
               'plan_sha256': digest(plan), 'steps': [], 'complete': False}
    save(receipt_file, receipt)

    def create(path, body):
        step = {'path': path, 'create_started': True, 'id': None}
        receipt['steps'].append(step)
        save(receipt_file, receipt)
        value = api.call(path, 'POST', body)
        step['id'] = value['pk']
        step['expected'] = body
        save(receipt_file, receipt)
        return value

    provider = create('/api/v3/providers/radius/', {
        'name': plan['slug'], 'authentication_flow': None,
        'authorization_flow': current['flow'], 'invalidation_flow': current['invalidation'],
        'property_mappings': [], 'client_networks': plan['provider_network'],
        'shared_secret': plan['provider_secret'], 'mfa_support': True, 'certificate': None})
    app = create('/api/v3/core/applications/', {
        'name': 'Vantyr Family Wi-Fi', 'slug': plan['slug'], 'provider': provider['pk'],
        'policy_engine_mode': current['application']['policy_engine_mode'],
        'meta_description': 'Personal Wi-Fi authentication; device inspection requires separate verified enrollment.'})
    for group in current['groups']:
        create('/api/v3/policies/bindings/', {'target': app['pk'], **group})
    outpost = create('/api/v3/outposts/instances/', {
        'name': plan['slug'], 'type': 'radius', 'providers': [provider['pk']],
        'service_connection': None, 'config': plan['outpost_config']})
    identifier = outpost.get('token_identifier')
    if not isinstance(identifier, str) or not identifier:
        raise RuntimeError('Outpost did not supply its scoped credential identifier')
    token = api.call('/api/v3/core/tokens/' + urllib.parse.quote(identifier, safe='') + '/view_key/')['key']
    save(directory / 'runtime.json', {'origin': api.origin, 'home': plan['home'],
        'provider_id': provider['pk'], 'application_id': app['pk'], 'outpost_id': outpost['pk'],
        'outpost_token': token, 'provider_secret': plan['provider_secret']})
    receipt['complete'] = True
    save(receipt_file, receipt)
    print(json.dumps({'complete': True, 'provider_id': provider['pk'],
        'application': plan['slug'], 'outpost_id': outpost['pk'],
        'runtime': 'Private runtime credentials saved; no admin token retained',
        'wifi_changed': False}, indent=2))



def recover(api, directory):
    receipt_file = directory / 'receipt.json'
    receipt = json.loads(private_read(receipt_file))
    plan = json.loads(private_read(directory / 'plan.json'))
    if receipt['origin'] != api.origin or receipt['plan_sha256'] != digest(plan):
        raise RuntimeError('Recovery does not match this reviewed setup')
    steps = receipt['steps']
    if any(step.get('create_started') and step.get('id') is None for step in steps):
        raise RuntimeError('A creation acknowledgement is missing; do not adopt or delete resources by name')
    allowed = {'/api/v3/providers/radius/', '/api/v3/core/applications/',
               '/api/v3/policies/bindings/', '/api/v3/outposts/instances/'}
    own_bindings = {str(s['id']) for s in steps if s['path'] == '/api/v3/policies/bindings/'}
    app = next((s for s in steps if s['path'] == '/api/v3/core/applications/'), None)
    if app and not app.get('deleted'):
        current = api.rows('/api/v3/policies/bindings/?target=' + str(app['id']))
        if any(str(row['pk']) not in own_bindings for row in current):
            raise RuntimeError('Application access changed; recovery will not remove new bindings')
    for step in reversed(steps):
        if step.get('deleted'):
            continue
        if step['path'] not in allowed:
            raise RuntimeError('Recovery contains an unsupported resource')
        resource = plan['slug'] if step['path'] == '/api/v3/core/applications/' else str(step['id'])
        path = step['path'] + urllib.parse.quote(resource, safe='') + '/'
        try:
            current = api.call(path)
        except RuntimeError as error:
            if step.get('delete_started') and str(error).endswith('HTTP 404'):
                step['deleted'] = True
                save(receipt_file, receipt)
                continue
            raise
        for key, expected in step['expected'].items():
            if key == 'shared_secret' and current.get(key) in (None, '********'):
                continue
            if current.get(key) != expected:
                raise RuntimeError('Owned resource changed; recovery will not overwrite it')
        if step['path'] == '/api/v3/providers/radius/' and (
                current.get('outpost_set') or current.get('assigned_application_slug')):
            raise RuntimeError('RADIUS provider is still in use')
        if step.get('delete_started'):
            raise RuntimeError('Deletion acknowledgement is uncertain; inspect before retrying')
        step['delete_started'] = True
        save(receipt_file, receipt)
        api.call(path, 'DELETE')
        step['deleted'] = True
        save(receipt_file, receipt)
    runtime = directory / 'runtime.json'
    if runtime.exists():
        runtime.unlink()
    receipt['recovered'] = True
    save(receipt_file, receipt)
    print(json.dumps({'recovered': True, 'wifi_changed': False}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('command', choices=['prepare', 'apply', 'recover'])
    parser.add_argument('--origin', required=True)
    parser.add_argument('--token-file', required=True)
    parser.add_argument('--directory', type=Path, required=True)
    parser.add_argument('--home')
    parser.add_argument('--application')
    parser.add_argument('--flow')
    parser.add_argument('--provider-network')
    parser.add_argument('--approve', action='store_true')
    args = parser.parse_args()
    os.umask(0o077)
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    info = args.directory.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_mode & 0o077 or info.st_uid != os.getuid():
        parser.error('Use a private setup directory')
    import fcntl
    with (args.directory / '.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        api = Api(args.origin, args.token_file)
        if args.command == 'prepare':
            if not all((args.home, args.application, args.flow, args.provider_network)):
                parser.error('Preparation needs home, application, flow and exact private provider subnet')
            if (args.directory / 'receipt.json').exists():
                parser.error('Existing started setup must not be overwritten')
            prepare(api, args, args.directory)
        elif args.approve:
            if args.command == 'recover':
                recover(api, args.directory)
            else:
                apply(api, args.directory)
        else:
            parser.error('Review the saved plan, then pass --approve')


if __name__ == '__main__':
    try:
        main()
    except (RuntimeError, ValueError, KeyError) as error:
        # No raw API response or HTTP exception with request credentials.
        print('Setup stopped: ' + str(error), file=__import__('sys').stderr)
        raise SystemExit(1)
