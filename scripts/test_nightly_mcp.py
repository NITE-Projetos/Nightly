"""Offline tests: no real token, network, browser or local user credential access."""
import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import nightly_mcp as mcp


class NightlyClientTests(unittest.TestCase):
    def test_pairing_does_not_print_device_or_bearer_secret(self):
        browser = "a" * 43
        device = "b" * 43
        token = "nite_pair_" + "c" * 43
        start = {"device_code": device, "user_code": browser[:8],
                 "verification_uri_complete": mcp.ORIGIN + mcp.PAIR + "/authorize?code=" + browser}
        output = io.StringIO()
        with patch.object(mcp, "private_directory"), patch.object(mcp, "post", side_effect=[
            (200, start), (200, {"status":"authorization_pending"}),
            (200, {"status":"authorized", "access_token":token,"scope":"read","expires_at":"2030-01-01"})
        ]) as post, patch.object(mcp.webbrowser, "open", return_value=True), patch.object(mcp.time, "sleep"), patch.object(mcp, "save_credential") as save, contextlib.redirect_stdout(output):
            mcp.connect("read", "Test")
        self.assertEqual(post.call_args_list[1].args[1], {"device_code": device})
        self.assertEqual(save.call_args.args[0]["access_token"], token)
        self.assertNotIn(device, output.getvalue())
        self.assertNotIn(token, output.getvalue())
        self.assertIn(browser[:8], output.getvalue())

    def test_rejects_foreign_verification_host(self):
        with patch.object(mcp, "private_directory"), patch.object(mcp, "post", return_value=(200, {
            "device_code": "b"*43, "user_code": "a"*8,
            "verification_uri_complete": "https://example.invalid/api/v1/mcp/pair/authorize?code="+"a"*43
        })), patch.object(mcp.webbrowser, "open") as browser:
            with self.assertRaises(mcp.NightlyError):
                mcp.connect("read","Test")
        browser.assert_not_called()

    def test_administrative_pairing_preserves_the_exact_authorized_scope(self):
        for scope in ("cluster_read", "cluster_propose"):
            with self.subTest(scope=scope):
                start = {"device_code": "b" * 43, "user_code": "aaaaaaaa",
                         "verification_uri_complete": mcp.ORIGIN + mcp.PAIR + "/authorize?code=" + "a" * 43}
                result = {"status": "authorized", "access_token": "nite_pair_" + "c" * 43,
                          "scope": scope}
                with patch.object(mcp, "private_directory"), patch.object(mcp, "post", side_effect=[
                    (200, start), (200, result)
                ]) as post, patch.object(mcp.webbrowser, "open"), patch.object(mcp.time, "sleep"), patch.object(mcp, "save_credential") as save, contextlib.redirect_stdout(io.StringIO()):
                    mcp.connect(scope, "Test")
                self.assertEqual(post.call_args_list[0].args[1]["scope"], scope)
                self.assertEqual(save.call_args.args[0]["scope"], scope)

                # Do not silently accept an escalated (or downgraded) scope.
                result["scope"] = "propose"
                with patch.object(mcp, "private_directory"), patch.object(mcp, "post", side_effect=[
                    (200, start), (200, result)
                ]), patch.object(mcp.webbrowser, "open"), patch.object(mcp.time, "sleep"), patch.object(mcp, "save_credential") as save, contextlib.redirect_stdout(io.StringIO()):
                    with self.assertRaises(mcp.NightlyError):
                        mcp.connect(scope, "Test")
                save.assert_not_called()

    def test_status_does_not_print_token(self):
        token = "nite_pair_"+"c"*43
        out=io.StringIO()
        with patch.object(mcp,"load_credential",return_value={"access_token":token,"scope":"read"}), patch.object(mcp,"post",return_value=(200,{"result":{"tools":[{"name":"list_projects"}]}})), contextlib.redirect_stdout(out):
            mcp.status()
        self.assertNotIn(token,out.getvalue())
        self.assertEqual(json.loads(out.getvalue())["tools"],["list_projects"])

    def test_bridge_passes_negotiated_version_and_keeps_stdout_json_rpc(self):
        token = "nite_pair_"+"c"*43
        init={"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}
        ping={"jsonrpc":"2.0","id":2,"method":"ping"}
        stdin=io.TextIOWrapper(io.BytesIO(("\n".join(map(json.dumps,[init,ping]))+"\n").encode()))
        out=io.StringIO()
        with patch.object(mcp,"load_credential",return_value={"access_token":token}), patch.object(mcp,"post",side_effect=[
            (200,{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}),
            (200,{"jsonrpc":"2.0","id":2,"result":{}})
        ]) as post, patch.object(mcp.sys,"stdin",stdin), contextlib.redirect_stdout(out):
            mcp.serve()
        self.assertEqual(post.call_args_list[1].args[3],"2025-11-25")
        self.assertEqual(len(out.getvalue().splitlines()),2)
        self.assertNotIn(token,out.getvalue())

    def test_credential_roundtrip_on_current_os(self):
        # Uses a synthetic secret in a temporary folder, never the user's actual store.
        with tempfile.TemporaryDirectory() as folder, patch.object(mcp,"directory",return_value=Path(folder)/"private"):
            credential={"access_token":"nite_pair_"+"c"*43,"scope":"read"}
            try:
                mcp.save_credential(credential)
            except mcp.NightlyError as exc:
                if mcp.os.name=="nt":
                    self.skipTest("DPAPI unavailable in this test environment")
                raise exc
            self.assertEqual(mcp.load_credential(),credential)
            if mcp.os.name=="nt":
                self.assertNotIn(credential["access_token"].encode(),mcp.credential_file().read_bytes())


if __name__=="__main__":
    unittest.main()
