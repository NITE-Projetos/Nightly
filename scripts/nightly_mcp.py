#!/usr/bin/env python3
"""Nightly MCP pairing + local stdio bridge. Python 3.10+, no packages required."""
import argparse
import ctypes
import json
import os
from pathlib import Path
import re
import stat
import sys
import tempfile
import time
import urllib.error
import urllib.request
import webbrowser

ORIGIN = "https://nightly.nite.tec.br"
PAIR = "/api/v1/mcp/pair"
CODE = re.compile(r"[A-Za-z0-9_-]{43}\Z")
TOKEN = re.compile(r"nite_pair_[A-Za-z0-9_-]{43}\Z")
MAX_MESSAGE = 16 * 1024
MAX_RESPONSE = 2 * 1024 * 1024


class NightlyError(Exception):
    pass


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


# Default urllib TLS verification stays enabled. Never send bearer tokens to redirects.
OPENER = urllib.request.build_opener(NoRedirect())


def post(path, payload, token=None, version=None):
    if path not in (PAIR + "/start", PAIR + "/poll", "/mcp"):
        raise NightlyError("Endpoint não permitido.")
    headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
    if token:
        headers["Authorization"] = "Bearer " + token
    if version:
        headers["MCP-Protocol-Version"] = version
    req = urllib.request.Request(ORIGIN + path, data=json.dumps(payload).encode(), headers=headers, method="POST")
    try:
        with OPENER.open(req, timeout=65) as response:
            raw = response.read(MAX_RESPONSE + 1)
            if len(raw) > MAX_RESPONSE:
                raise NightlyError("Resposta muito grande.")
            return response.status, json.loads(raw) if raw else None
    except urllib.error.HTTPError as exc:
        # Do not print server bodies, request headers, credentials or raw exceptions.
        return exc.code, None
    except (OSError, ValueError):
        raise NightlyError("Falha de conexão ou resposta inválida do Nightly.") from None


def directory():
    if os.name == "nt":
        root = os.environ.get("LOCALAPPDATA")
        if not root:
            raise NightlyError("LOCALAPPDATA indisponível.")
        return Path(root) / "Nightly" / "mcp"
    return Path(os.environ.get("XDG_STATE_HOME") or Path.home() / ".local" / "state") / "nightly" / "mcp"


def dpapi(data, decrypt=False):
    """Windows user-scoped DPAPI, without plaintext files or subprocess arguments."""
    from ctypes import wintypes

    class Blob(ctypes.Structure):
        _fields_ = [("cbData", wintypes.DWORD), ("pbData", ctypes.POINTER(ctypes.c_ubyte))]

    crypt = ctypes.WinDLL("crypt32", use_last_error=True)
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.LocalFree.argtypes = [ctypes.c_void_p]
    kernel.LocalFree.restype = ctypes.c_void_p
    buf = (ctypes.c_ubyte * len(data)).from_buffer_copy(data)
    source = Blob(len(data), buf)
    result = Blob()
    fn = crypt.CryptUnprotectData if decrypt else crypt.CryptProtectData
    fn.argtypes = [ctypes.POINTER(Blob), ctypes.c_void_p, ctypes.c_void_p,
                   ctypes.c_void_p, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(Blob)]
    fn.restype = wintypes.BOOL
    if not fn(ctypes.byref(source), None, None, None, None, 1, ctypes.byref(result)):
        raise NightlyError("Não foi possível acessar a credencial protegida pelo Windows.")
    try:
        return ctypes.string_at(result.pbData, result.cbData)
    finally:
        kernel.LocalFree(ctypes.cast(result.pbData, ctypes.c_void_p))


def credential_file():
    return directory() / "credential.dat"


def private_directory():
    folder = directory()
    folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    if folder.is_symlink() or not folder.is_dir():
        raise NightlyError("Diretório de credenciais inseguro.")
    if os.name != "nt":
        st = folder.stat()
        if st.st_uid != os.getuid() or stat.S_IMODE(st.st_mode) & 0o077:
            raise NightlyError("Diretório de credenciais deve pertencer ao usuário e ter permissão 700.")
    return folder


def save_credential(credential):
    folder = private_directory()
    raw = json.dumps(credential).encode()
    if os.name == "nt":
        raw = dpapi(raw)
    fd, tmp = tempfile.mkstemp(prefix=".credential-", dir=folder)
    try:
        with os.fdopen(fd, "wb") as file:
            file.write(raw)
        os.replace(tmp, credential_file())
    finally:
        if os.path.exists(tmp):
            os.unlink(tmp)


def load_credential():
    private_directory()
    path = credential_file()
    if not path.exists() or path.is_symlink():
        raise NightlyError("Nenhuma conexão local. Execute connect.")
    if os.name != "nt":
        st = path.stat()
        if not stat.S_ISREG(st.st_mode) or st.st_uid != os.getuid() or stat.S_IMODE(st.st_mode) & 0o077:
            raise NightlyError("Arquivo de credenciais inseguro; requer permissão 600.")
    raw = path.read_bytes()
    if os.name == "nt":
        raw = dpapi(raw, decrypt=True)
    try:
        value = json.loads(raw)
        if not TOKEN.fullmatch(value.get("access_token", "")):
            raise ValueError()
        return value
    except (ValueError, TypeError, AttributeError):
        raise NightlyError("Credencial inválida. Renove a conexão.") from None


def connect(scope, client_name):
    # Stop before asking the user to approve if the local protected store is unusable.
    private_directory()
    http, data = post(PAIR + "/start", {"scope": scope, "client_name": client_name})
    if http != 200 or not isinstance(data, dict):
        raise NightlyError(f"Emparelhamento indisponível (HTTP {http}).")
    device_code = data.get("device_code", "")
    verification = data.get("verification_uri_complete", "")
    expected = ORIGIN + PAIR + "/authorize?code="
    browser_code = verification[len(expected):] if verification.startswith(expected) else ""
    if not CODE.fullmatch(device_code) or not CODE.fullmatch(browser_code) or data.get("user_code") != browser_code[:8]:
        raise NightlyError("Resposta de emparelhamento inválida.")
    print("Confira este código na página do Nightly: " + browser_code[:8], flush=True)
    print("Autorize no navegador usando sua conta institucional. Não envie o código a terceiros.", flush=True)
    print("Se a janela não aparecer, abra este link no navegador já logado (não compartilhe): " + verification, flush=True)
    try:
        webbrowser.open(verification)
    except webbrowser.Error:
        pass  # The user can open the displayed link manually.
    deadline = time.monotonic() + 300
    interval = 3
    while time.monotonic() < deadline:
        time.sleep(interval)
        http, result = post(PAIR + "/poll", {"device_code": device_code})
        if http == 429:
            interval = min(interval + 3, 15)
            continue
        if http != 200 or not isinstance(result, dict):
            raise NightlyError(f"Falha ao concluir emparelhamento (HTTP {http}).")
        status = result.get("status")
        if status == "authorization_pending":
            continue
        if status == "slow_down":
            interval = min(interval + 3, 15)
            continue
        if status != "authorized":
            raise NightlyError("Conexão expirada, negada ou indisponível. Inicie novamente.")
        if not TOKEN.fullmatch(result.get("access_token", "")) or result.get("scope") != scope:
            raise NightlyError("Credencial ou escopo inválido.")
        save_credential({"access_token": result["access_token"], "scope": scope, "expires_at": result.get("expires_at")})
        print("Conexão Nightly autorizada. Credencial armazenada localmente; nenhum token exibido.")
        return
    raise NightlyError("Tempo de autorização esgotado.")


def status():
    value = load_credential()
    http, result = post("/mcp", {"jsonrpc": "2.0", "id": 1, "method": "tools/list"}, value["access_token"])
    if http != 200 or not isinstance(result, dict) or not isinstance(result.get("result", {}).get("tools"), list):
        raise NightlyError(f"Conexão não validada (HTTP {http}); reconecte se expirada ou revogada.")
    names = [tool.get("name") for tool in result["result"]["tools"]]
    print(json.dumps({"connected": True, "scope": value.get("scope"), "expires_at": value.get("expires_at"), "tools": names}, ensure_ascii=True))


def send(message):
    # stdout is reserved exclusively for MCP JSON-RPC messages.
    sys.stdout.write(json.dumps(message, ensure_ascii=True, separators=(",", ":")) + "\n")
    sys.stdout.flush()


def serve():
    value = load_credential()
    token = value["access_token"]
    version = None
    for line in sys.stdin.buffer:
        message = None
        try:
            if len(line) > MAX_MESSAGE:
                raise ValueError()
            message = json.loads(line)
            if not isinstance(message, dict) or message.get("jsonrpc") != "2.0":
                raise ValueError()
            http, result = post("/mcp", message, token, version)
            if "id" not in message:
                continue
            if http == 200 and isinstance(result, dict):
                if message.get("method") == "initialize":
                    negotiated = result.get("result", {}).get("protocolVersion")
                    if isinstance(negotiated, str):
                        version = negotiated
                send(result)
                continue
            error = "Conexão Nightly expirada ou revogada; execute connect." if http == 401 else f"Nightly indisponível (HTTP {http})."
        except (ValueError, TypeError, NightlyError):
            error = "Mensagem inválida ou falha de comunicação com Nightly."
        if not isinstance(message, dict) or "id" in message:
            send({"jsonrpc": "2.0", "id": message.get("id") if isinstance(message, dict) else None, "error": {"code": -32000, "message": error}})


def main():
    parser = argparse.ArgumentParser(description="Cliente local MCP Nightly")
    sub = parser.add_subparsers(dest="command", required=True)
    login = sub.add_parser("connect", help="Autorizar pelo navegador")
    login.add_argument("--scope", choices=("read", "propose", "cluster_read", "cluster_propose"), default="read")
    login.add_argument("--client-name", default="Nightly Local AI")
    sub.add_parser("status", help="Validar catálogo sem expor o token")
    sub.add_parser("serve", help="Transporte MCP stdio")
    sub.add_parser("forget", help="Apagar credencial local (revogue no portal também)")
    args = parser.parse_args()
    try:
        if args.command == "connect":
            connect(args.scope, args.client_name)
        elif args.command == "status":
            status()
        elif args.command == "serve":
            serve()
        else:
            private_directory()
            credential_file().unlink(missing_ok=True)
            print("Credencial local removida. Revogue a conexão no portal Nightly.")
        return 0
    except (OSError, NightlyError) as exc:
        # The generic OS message may contain a local path, never credential content.
        print(str(exc) if isinstance(exc, NightlyError) else "Erro no armazenamento ou conexão local.", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
