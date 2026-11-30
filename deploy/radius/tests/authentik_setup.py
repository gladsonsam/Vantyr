"""Lifecycle checks for the bounded Authentik deployment adapter, no live writes."""
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('setup', Path(__file__).parents[1] / 'authentik_setup.py')
setup = importlib.util.module_from_spec(spec)
spec.loader.exec_module(setup)


class Api:
    origin = 'https://accounts.fixture.invalid'

    def __init__(self):
        self.created = []
        self.deleted = []
        self.fail_create = False
        self.flow = {'pk': 'flow', 'slug': 'existing-authentication', 'designation': 'authentication'}
        self.app = {'pk': 'source-app', 'slug': 'parent-app', 'policy_engine_mode': 'any'}
        self.bindings = [{'pk': 'source-binding', 'group': 'family-group', 'order': 0,
                          'enabled': True, 'negate': False, 'timeout': 30}]
        self.objects = {}

    def rows(self, path):
        if path.startswith('/api/v3/flows/instances/?slug=default-invalidation-flow'):
            return [{'pk': 'invalidation'}]
        if path.startswith('/api/v3/flows/instances/'):
            return [self.flow.copy()]
        if path.startswith('/api/v3/flows/bindings/'):
            return [{'stage_obj': {'meta_model_name': kind}} for kind in (
                'authentik_stages_identification.identificationstage',
                'authentik_stages_password.passwordstage',
                'authentik_stages_authenticator_validate.authenticatorvalidatestage')]
        if path.startswith('/api/v3/policies/bindings/?target=source-app'):
            return self.bindings
        if path.startswith('/api/v3/policies/bindings/?target='):
            return [v for p, v in self.objects.items() if p.startswith('/api/v3/policies/bindings/')]
        if path.startswith(('/api/v3/core/applications/', '/api/v3/providers/radius/')):
            return []
        raise AssertionError(path)

    def call(self, path, method='GET', body=None):
        if method == 'POST':
            value = {**body, 'pk': str(len(self.created) + 1)}
            if path == '/api/v3/outposts/instances/':
                value['token_identifier'] = 'scoped-outpost'
            resource = body['slug'] if path == '/api/v3/core/applications/' else value['pk']
            self.objects[path + resource + '/'] = value
            self.created.append((path, body.copy()))
            if self.fail_create:
                raise RuntimeError('Lost acknowledgement')
            return value
        if method == 'DELETE':
            self.deleted.append(path)
            del self.objects[path]
            return None
        if path == '/api/v3/core/applications/parent-app/':
            return self.app.copy()
        if path == '/api/v3/outposts/instances/default_settings/':
            return {'config': {'authentik_host_insecure': False}}
        if path == '/api/v3/core/tokens/scoped-outpost/view_key/':
            return {'key': 'fixture-scoped-runtime-token'}
        return self.objects[path].copy()


class Cases(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.directory = Path(self.temp.name)
        self.directory.chmod(0o700)
        self.api = Api()
        class Args:
            home = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'
            application = 'parent-app'
            flow = 'existing-authentication'
            provider_network = '172.29.0.0/16'
        self.args = Args()

    def tearDown(self):
        self.temp.cleanup()

    def prepare(self):
        setup.prepare(self.api, self.args, self.directory)

    def test_review_is_read_only_then_setup_preserves_source_and_uses_scoped_runtime_token(self):
        self.prepare()
        self.assertEqual(self.api.created, [])
        setup.apply(self.api, self.directory)
        self.assertEqual(len(self.api.created), 4)
        self.assertEqual(self.api.created[0][1]['authorization_flow'], 'flow')
        self.assertTrue(self.api.created[0][1]['mfa_support'])
        self.assertEqual(self.api.created[2][1]['group'], 'family-group')
        self.assertIsNone(self.api.created[3][1]['service_connection'])
        self.assertEqual(self.api.app['slug'], 'parent-app')
        runtime = json.loads(setup.private_read(self.directory / 'runtime.json'))
        self.assertEqual(runtime['outpost_token'], 'fixture-scoped-runtime-token')
        self.assertNotIn('admin_token', runtime)
        setup.recover(self.api, self.directory)
        self.assertEqual(len(self.api.deleted), 4)
        self.assertFalse((self.directory / 'runtime.json').exists())

    def test_lost_create_ack_is_not_repeated_or_adopted_by_name(self):
        self.prepare()
        self.api.fail_create = True
        with self.assertRaisesRegex(RuntimeError, 'Lost acknowledgement'):
            setup.apply(self.api, self.directory)
        self.api.fail_create = False
        with self.assertRaisesRegex(RuntimeError, 'already started'):
            setup.apply(self.api, self.directory)
        with self.assertRaisesRegex(RuntimeError, 'acknowledgement is missing'):
            setup.recover(self.api, self.directory)
        self.assertEqual(len(self.api.created), 1)
        self.assertEqual(self.api.deleted, [])

    def test_flow_or_group_access_changes_require_new_review(self):
        self.prepare()
        self.api.flow['designation'] = 'authorization'
        with self.assertRaisesRegex(RuntimeError, 'changed'):
            setup.apply(self.api, self.directory)
        self.assertEqual(self.api.created, [])
        self.api.bindings = []
        with self.assertRaisesRegex(RuntimeError, 'explicit positive'):
            setup.source(self.api, 'parent-app', 'existing-authentication')

    def test_outpost_drift_is_preserved_and_secret_symlinks_are_rejected(self):
        self.prepare()
        setup.apply(self.api, self.directory)
        key = next(k for k in self.api.objects if k.startswith('/api/v3/outposts/instances/'))
        self.api.objects[key]['providers'] = ['another-provider']
        with self.assertRaisesRegex(RuntimeError, 'changed'):
            setup.recover(self.api, self.directory)
        self.assertEqual(self.api.deleted, [])
        (self.directory / 'link').symlink_to(self.directory / 'plan.json')
        with self.assertRaises(OSError):
            setup.private_read(self.directory / 'link')


if __name__ == '__main__':
    unittest.main()
