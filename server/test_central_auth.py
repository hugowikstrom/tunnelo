"""Actual authentication hooks isolated from SSH, personal files and listeners."""
import ast
import os
import threading
from pathlib import Path
from types import ModuleType, SimpleNamespace
import sys
import unittest
from unittest.mock import Mock, patch
from flask import Flask, session, request, jsonify, redirect, url_for, g

from flask import abort

# En attrapp med samma gränssnitt som den riktiga modulen.
webbauth = ModuleType('webbauth')
webbauth.COOKIE = 'ais_session'
webbauth.user_for = webbauth.revoke = lambda token: None


def _fraga(namn):
    try:
        return getattr(webbauth, namn)(request.cookies.get(webbauth.COOKIE, ''))
    except (OSError, RuntimeError):
        abort(503)


webbauth.flask_user = lambda: _fraga('user_for')
webbauth.flask_logout = lambda: _fraga('revoke')
sys.modules['webbauth'] = webbauth
os.environ['TUNNELO_CENTRAL'] = 'chefen=chef@example.test'
sys.path.insert(0, str(Path(__file__).parent))
import central
del os.environ['TUNNELO_CENTRAL']


class CentralAuthTests(unittest.TestCase):
    def setUp(self):
        self.app = Flask(__name__)
        self.app.secret_key = 'synthetic-secret'
        self.users = {'chef@example.test': {'epost': 'chef@example.test', 'admin': True}}
        self.trusted = Mock(return_value=None)
        namespace = dict(app=self.app, session=session, request=request, g=g, redirect=redirect,
                         url_for=url_for, central=central, threading=threading, time=SimpleNamespace(sleep=lambda _: None),
                         las_anvandare=lambda: self.users, finns_admin=lambda: True, AUTHVAGAR=(),
                         trusted_epost=self.trusted, glom_enhet=Mock())
        names = {'inloggad', 'ar_admin', 'logga_in', 'krav_login', 'logout', 'bevaka_central_socket'}
        tree = ast.parse(Path(__file__).with_name('webapp.py').read_text())
        nodes = [node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name in names]
        for node in nodes: node.decorator_list = []
        exec(compile(ast.Module(body=nodes, type_ignores=[]), 'webapp.py', 'exec'), namespace)
        self.namespace = namespace
        self.app.before_request(namespace['krav_login'])
        self.app.add_url_rule('/', 'home', lambda: 'start')  # öppen
        self.app.add_url_rule('/terminal', 'terminal', lambda: jsonify(dict(session)))
        self.app.add_url_rule('/login', 'login', lambda: 'login')
        self.app.add_url_rule('/logout', 'logout', namespace['logout'])
        self.client = self.app.test_client()
        self.client.set_cookie('ais_session', 'synthetic-token')

    def test_exact_mapping_revalidation_and_no_trusted_device(self):
        with patch.object(webbauth, 'user_for', side_effect=[{'username': 'chefen'}, None]):
            response = self.client.get('/terminal')
            self.assertEqual(response.json['epost'], 'chef@example.test')
            self.assertTrue(response.json['ais_central'])
            self.assertTrue(response.json['admin'])
            self.assertFalse(any('tunnelo_device' in value for value in response.headers.getlist('Set-Cookie')))
            self.assertEqual(self.client.get('/terminal').status_code, 302)
        with self.client.session_transaction() as state:
            self.assertNotIn('inloggad', state)
            self.assertNotIn('epost', state)
        self.trusted.assert_not_called()

    def test_other_identity_or_missing_mapping_is_denied(self):
        for central in [{'username': 'intruder'}, {'username': 'chefen'}]:
            self.users = {}
            with patch.object(webbauth, 'user_for', return_value=central):
                self.assertEqual(self.client.get('/terminal').status_code, 302)

    def test_native_session_remains_native(self):
        self.users['native@example.test'] = {'epost': 'native@example.test', 'admin': False}
        with self.client.session_transaction() as state:
            state.update(inloggad=True, epost='native@example.test', admin=False)
        with patch.object(webbauth, 'user_for', side_effect=AssertionError('must use native session')):
            response = self.client.get('/terminal')
            self.assertEqual(response.json['epost'], 'native@example.test')
            self.assertFalse(response.json['admin'])
            self.assertNotIn('ais_central', response.json)

    def test_removed_or_demoted_account_loses_access_at_once(self):
        self.users['native@example.test'] = {'epost': 'native@example.test', 'admin': False}
        with self.client.session_transaction() as state:
            state.update(inloggad=True, epost='native@example.test', admin=True)
        with patch.object(webbauth, 'user_for', return_value=None):
            self.assertFalse(self.client.get('/terminal').json['admin'])
            del self.users['native@example.test']
            self.assertEqual(self.client.get('/terminal').status_code, 302)

    def test_service_failure_fails_closed(self):
        with patch.object(webbauth, 'user_for', side_effect=RuntimeError('unavailable')):
            self.assertEqual(self.client.get('/terminal').status_code, 503)

    def test_logout_revokes_central(self):
        with patch.object(webbauth, 'user_for', return_value={'username': 'chefen'}), patch.object(webbauth, 'revoke') as revoke:
            self.assertEqual(self.client.get('/logout').status_code, 302)
            revoke.assert_called_once_with('synthetic-token')
        with self.client.session_transaction() as state:
            self.assertNotIn('inloggad', state)

    def test_websocket_rechecks_and_closes_on_revoke_or_failure(self):
        for error in [None, RuntimeError('unavailable')]:
            socket = SimpleNamespace(connected=True, close=Mock())
            with self.app.test_request_context('/', headers={'Cookie': 'ais_session=synthetic-token'}):
                session['ais_central'] = True
                with patch('threading.Thread') as thread, patch.object(webbauth, 'user_for', return_value=None, side_effect=error):
                    self.namespace['bevaka_central_socket'](socket)
                    thread.call_args.kwargs['target']()
                    socket.close.assert_called_once()


if __name__ == '__main__': unittest.main()
