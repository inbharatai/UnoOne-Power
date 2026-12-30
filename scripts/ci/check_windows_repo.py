#!/usr/bin/env python3
"""Offline Windows source gate (Python 3.9+, stdlib). Not a Windows build or device test."""
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DESKTOP = 'apps/desktop/src-tauri'
MOBILE = ('android-app', 'packages/android-vault-jni', 'platform-adapters/android',
          '.github/workflows/android-ci.yml', '.github/workflows/mobile-protection.yml',
          'scripts/MOBILE_PROTECTED_TREE', 'scripts/MOBILE_GOLDEN_HASHES.txt')
PREREQ = re.compile(r'android-app|android-vault-jni|platform-adapters[/\\]android|android[_-](?:home|sdk|ndk)|'
                    r'gradlew|setup-android|mobile[_-]protect|check_(?:speech_language|tool_contract)_sync|'
                    r'(?:test_android|test_kotlin|verify_unoone_v2_invariants)\.py', re.I)


def read(path):
    return path.read_text(encoding='utf-8-sig')


def require(value, message):
    if not value:
        raise ValueError(message)


def unique(pairs):
    data = dict(pairs)
    require(len(data) == len(pairs), 'duplicate JSON key')
    return data


def load(path):
    return json.loads(read(path), object_pairs_hook=unique)


def check_boundary(root):
    for name in MOBILE:
        require(not (root / name).exists(), f'mobile-only path restored: {name}')
    # Deliberately check the explicit list style used here. Cargo validates full TOML in CI.
    cargo = re.sub(r'(?m)#.*$', '', read(root / 'Cargo.toml'))
    match = re.search(r'(?ms)^members\s*=\s*\[(.*?)\]', cargo)
    require(match, 'expected explicit Cargo workspace members')
    members = json.loads('[' + match[1].rstrip().rstrip(',') + ']')
    for name in (DESKTOP, 'apps/starter/windows', 'packages/local-peer-sync',
                 'packages/browser-policy', 'packages/vault-core', 'packages/usb-manifest',
                 'packages/speech-contracts', 'packages/tool-contracts', 'packages/capability-contracts'):
        require(name in members, f'missing workspace member: {name}')
    sources = [root / 'Cargo.toml'] + [root / name / 'Cargo.toml' for name in members]
    for ext in ('*.yml', '*.yaml'):
        sources.extend((root / '.github/workflows').glob(ext))
    for path in sources:
        for number, line in enumerate(read(path).splitlines(), 1):
            if path.name == "Cargo.toml" and re.match(r"^\s*description\s*=", line):
                continue
            if not line.lstrip().startswith('#'):
                require(not PREREQ.search(line), f'mobile prerequisite: {path}:{number}')
    scripts = load(root / 'apps/desktop/src/package.json')['scripts']
    require(scripts['build'] and not PREREQ.search(str(scripts)), 'check desktop npm scripts')


def check_tools(tools):
    ids = {row['id'] for row in tools}
    require(len(ids) == len(tools) and all(ids), 'duplicate or empty tool ID')
    require(any('desktop' in row['platforms'] for row in tools), 'missing desktop vocabulary')
    for row in tools:
        risk = row['risk_class']
        require(risk in ('BLOCK', 'DIRECT', 'CONFIRM', 'STRONG_CONFIRM'), row['id'] + ': risk')
        require((risk == 'BLOCK') == (row['status'] == 'blocked'), row['id'] + ': status')
        require(not row.get('equivalent') or row['equivalent'] in ids, row['id'] + ': equivalent')
        if 'android' in row['platforms'] and row['status'] == 'active' and 'CONFIRM' in risk:
            require(row['timeout_ms'] == 60000, row['id'] + ': shared confirmation window')


def check_speech(aliases):
    folded = {key.lower(): value for key, value in aliases.items()}
    for key, value in aliases.items():
        require(value and folded[key.lower()] == value, 'conflicting language alias: ' + key)
    for key, value in [('auto', 'auto'), ('as', 'as-IN'), ('hi', 'hi-IN'), ('hinglish', 'hi-en-codemix')]:
        require(folded.get(key) == value, 'language mapping changed: ' + key)


def check_contracts(root):
    contracts = {}
    for crate, table, schema in [('speech', 'languages', 'inbharat.speech.languages.v1'),
                                 ('tool', 'tools', 'inbharat.pai.tools.v1'),
                                 ('capability', 'capability', 'inbharat.pai.capability.v1')]:
        folder = root / 'packages' / (crate + '-contracts')
        name = table + '.v1.json'
        contracts[crate] = load(folder / name)
        require(contracts[crate]['schema'] == schema, name + ': schema')
        require(f'include_str!("../{name}")' in read(folder / 'src/lib.rs'), name + ': embedding')
    check_speech(contracts['speech']['aliases'])
    check_tools(contracts['tool']['tools'])
    require(len(contracts['capability']['records']) >= 5, 'capability records incomplete')
    for name in ('vault-core/test-vectors/vault-cross-platform.json',
                 'personal-agent-contracts/fixtures/replica_change.json',
                 'personal-agent-contracts/fixtures/negative_cases.json'):
        require(load(root / 'packages' / name), 'empty fixture: ' + name)


def check_desktop(root):
    app = root / DESKTOP
    require(load(app / 'tauri.conf.json')['build']['frontendDist'] == '../src/dist', 'frontendDist')
    cargo = read(app / 'Cargo.toml')
    require(re.search(r'(?m)^default\s*=\s*\[\s*"custom-protocol"\s*,\s*"smartbridge"\s*\]', cargo), 'unsafe desktop default features')
    main = read(app / 'src/main.rs')
    for token in ('peer_sync::peer_sync_command', 'peer_sync::peer_sync_cancel', 'browser::browser_start_session'):
        require(token in main, 'missing IPC registration: ' + token)
    for path in ('Cargo.lock', 'apps/starter/windows/src/main.rs', 'apps/desktop/src/package-lock.json',
                 DESKTOP + '/src/browser.rs', DESKTOP + '/src/peer_sync.rs',
                 'apps/desktop/src/src/components/PeerSyncPanel.tsx', 'apps/desktop/src/src/components/BrowserWorkspace.tsx',
                 'apps/desktop/src/tests/peer-sync-mounted.test.mjs', 'apps/desktop/src/tests/browser-workspace-window.test.mjs',
                 'packages/local-peer-sync/tests/peers.rs', 'packages/local-peer-sync/tests/unified.rs',
                 'vendor/inbharat-harness/Cargo.toml', DESKTOP + '/src/bharat_audio.rs'):
        require((root / path).is_file() and (root / path).stat().st_size, 'missing or empty: ' + path)


def main():
    failures = 0
    for check in (check_boundary, check_contracts, check_desktop):
        try:
            check(ROOT)
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
            print(f'FAIL {check.__name__}: {exc}', file=sys.stderr)
            failures += 1
        else:
            print('PASS', check.__name__)
    return int(bool(failures))


if __name__ == '__main__':
    sys.exit(main())
