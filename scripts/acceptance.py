#!/usr/bin/env python3
"""Run local acceptance checks with private profiles and retain the evidence.

Requires a user-supplied Data directory. Never downloads assets or publishes a
release. Component tests and controller playthroughs are intentionally separate.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import struct
import subprocess
import sys
import time
import zlib

from verify_cells import campaign_tables, inspect as inspect_cells


COMPONENTS = {
    'playthrough': 'M6 FIXTURE CHECKS PASSED',
    'm7b': '[PASS 8/8]',
    'm8a': 'M8a E2E Verification PASSED',
    'm8b': '12/12 PASSED',
    'm9a': 'M9a PASSED',
    'm9-1': 'M9.1 PASSED',
    'm10a': 'M10a PASSED',
    'm10b': 'M10b PASSED',
    'm11': 'M11 E2E Verification PASSED',
    'frontend': 'ALL 8 FRONT-END CHECKS PASSED',
    'phase-a': 'ALL 9 PHASE A CHECKS PASSED',
    'm4': 'ALL M4 GAMEPLAY DEPTH CHECKS PASSED',
    'phase-b': 'Phase B verification PASSED',
    'ch1-complete': '7/7 Chapter 1 component checks PASSED',
    'living-world': 'ALL 5 PR #12 LIVING WORLD CHECKS PASSED',
    'engine-stage1': 'ALL GENERIC ENGINE STAGE 1 CHECKS PASSED',
    'engine-stage2': 'ALL 4 GENERIC ENGINE STAGE 2 CHECKS PASSED',
    'engine-stage3': 'ALL GENERIC ENGINE STAGE 3 CHECKS PASSED',
    'engine-stage4': 'Generic Engine Stage 4 E2E: ALL CHECKS PASSED',
    'engine-b1': '--test-engine-b1 ALL 3/3 CHECKS PASSED',
    'engine-b2': 'ALL Engine Phase B · Part 2 checks PASSED',
    'engine-b3': 'ALL Engine Phase B · Part 3 checks PASSED',
    'script-director': '6 SCRIPT DIRECTOR FIXTURES PASSED',
    'authentic-polish': 'ALL PR #14 AUTHENTIC POLISH E2E CHECKS PASSED',
    'pr15-authentic': '--test-pr15-authentic ALL 5/5 CHECKS PASSED',
    'route-a-phase1': 'ROUTE A PHASE 1 FIXTURE CHECKS PASSED (6/6)',
    'route-a-phase2': 'Route A · Phase 2 E2E: ALL 6 CHECKS PASSED',
    'route-a-phase3': 'Route A · Phase 3 Layer-3 Systems E2E PASSED (7/7)',
    'route-a-phase4': 'Route A · Phase 4 Mojave World & Companions E2E: ALL 5/5 CHECKS PASSED',
    'walk-door': 'ALL M2 WALK + DOOR + ACTOR CHECKS PASSED',
    'rpg': 'ALL M3 RPG + DIALOGUE + COMBAT + SAVE/LOAD + PERF CHECKS PASSED',
    'm5': 'ALL M5 INTRO + COMPASS + QUEST CHAIN + CONTROLS CHECKS PASSED',
    'm7': 'Milestone M7a ALL CHECKS PASSED',
    'm9b': 'Milestone M9b ALL 9 CHECKS PASSED',
}
ROUTES = ('ch1', 'goodsprings', 'powder', 'ncr', 'legion', 'house', 'yesman')


def require(ok: bool, message: str) -> None:
    if not ok:
        raise ValueError(message)


def fingerprint(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open('rb') as f:
        for part in iter(lambda: f.read(1 << 20), b''):
            digest.update(part)
    return digest.hexdigest()


# Independent validation of the events reported by the route driver. A completed
# quest list by itself cannot demonstrate that a branch was played in order.
QUESTS = {
    'goodsprings': ['VMS16'], 'powder': ['VMS16b'],
    'ncr': ['VMQ01', 'VMQTops', 'VMS23', 'VMS29', 'VMQ05', 'vHDBattleController'],
    'legion': ['VMQ01', 'VMQTops', 'VMQ02', 'VHDLegionBattle'],
    'house': ['VMQ01', 'VMQTops', *[f'VMQHouse{i}' for i in range(1, 9)], 'VHDHouseBattle'],
    'yesman': ['VMQ01', 'VMQTops', 'VMQYesMan01', 'VMQYesMan02', 'VMQYesMan03', 'VHDIndependentBattle'],
}
OBJECTIVES = {
    'goodsprings': [10, 50, 60, 65, 70], 'powder': [10, 60, 70],
    'ncr': [10, 45], 'legion': [10, 20, (40, 41)],
    'house': [10, 20, 30, 40, 50, 90], 'yesman': [10, (20, 25), 30, 40, 50, 90],
}
NARRATION = {
    'ncr': ((61,), ('VEndingNCR',)),
    'legion': ((62,), ('VEndingCLCaesarAlive', 'VEndingCLCaesarDead')),
    'house': ((63,), ('VEndingMrHouse',)), 'yesman': ((64, 65), ('VEndingIndependent',)),
}


def faction_data(root: Path, version: int) -> dict:
    require(version >= 35, 'faction acceptance requires separate quest entries')
    tables = campaign_tables(root)
    missing = [name for name, count in tables.items() if not count]
    require(not missing, 'missing or empty faction data ' + ', '.join(missing))
    return {name: {'count': count, 'sha256': fingerprint(root / name)} for name, count in tables.items()}


def validate_campaign(doc: dict, route: str, chapter: int) -> None:
    campaign = doc.get('campaign')
    require(isinstance(campaign, dict) and campaign.get('complete') is True, 'unfinished campaign')
    quests = campaign['quests']
    require([q['edid'] for q in quests] == QUESTS[route], 'missing or reordered campaign quests')
    previous = chapter
    for quest in quests:
        require(type(quest['objective']) is int and type(quest['stage']) is int
                and type(quest['frame']) is int and quest['stage'] > 0
                and previous < quest['frame'] <= doc['frame'], 'invalid quest completion')
        seen = quest.get('objective_frame')
        require(type(seen) is int and chapter <= seen < quest['frame'],
                'missing earlier live objective for ' + quest['edid'])
        # Older reports have only the last objective. Never infer an alliance
        # from that field or from the parallel optional hostile marker.
        first = quest.get('first_objective_frame', seen)
        if 'first_objective' in quest or 'first_objective_frame' in quest:
            require(type(quest.get('first_objective')) is int
                    and type(quest.get('first_objective_frame')) is int
                    and chapter <= first <= seen
                    and (first != seen or quest['first_objective'] == quest['objective']),
                    'invalid first live objective for ' + quest['edid'])
        pledge = {'VMS23': 30, 'VMQHouse3': 45, 'VMQ02': 25, 'VMQYesMan02': 22}.get(quest['edid'])
        if ('pledge_frame' in quest or 'pledge_objective' in quest
                or (quest['edid'] == 'VMQHouse3' and quest['stage'] == 100)):
            at = quest.get('pledge_frame')
            require(pledge is not None and type(quest.get('pledge_objective')) is int
                    and quest['pledge_objective'] == pledge and type(at) is int
                    and 'first_objective_frame' in quest and first <= at <= seen
                    and (at != first or quest['first_objective'] == pledge)
                    and (at != seen or quest['objective'] == pledge),
                    'missing or invalid live pledge for ' + quest['edid'])
        previous = quest['frame']
    battle = campaign['battle_objectives']
    require(len(battle) == len(OBJECTIVES[route]), 'missing battle objectives')
    prior = quests[-2]['frame'] if len(quests) > 1 else chapter - 1
    for row, wanted in zip(battle, OBJECTIVES[route]):
        allowed = wanted if isinstance(wanted, tuple) else (wanted,)
        require(row['objective'] in allowed and prior < row['frame'] < previous,
                'wrong battle objective or frame')
        prior = row['frame']
    if route in NARRATION:
        ending = campaign.get('ending')
        states, topics = NARRATION[route]
        require(isinstance(ending, dict) and campaign.get('town') is None
                and ending['battle'] == QUESTS[route][-1] and ending['story_state'] in states
                and ending['topic'] in topics, 'wrong faction outcome')
        require(previous <= ending['faction_frame'] < ending['conclusion_frame']
                <= ending['screen_frame'] <= doc['frame'], 'premature ending')
    else:
        town = campaign.get('town')
        require(isinstance(town, dict) and campaign.get('ending') is None
                and town.get('raid_frame') == prior, 'missing raid')
        if route == 'goodsprings':
            recruits = town.get('recruits', {})
            require(set(recruits) == {'10', '20', '30', '40', '45'}
                    and all(chapter <= f < prior for f in recruits.values()), 'incomplete recruitment')
            require(type(town.get('dynamite_frame')) is int and recruits['40'] < town['dynamite_frame'] < prior,
                    'missing dynamite after recruitment')


def validate_report(doc: dict, route: str, mode: str, seed: int) -> None:
    require(doc.get('pass') is True and doc.get('result') == 'PASS', 'no success verdict')
    require(doc.get('mode') == mode and doc.get('route') == route, 'wrong mode or route')
    require(doc.get('seed') == seed, 'unexpected input seed')
    require(doc['frame'] > 0 and math.isfinite(doc['sim_t']) and doc['sim_t'] > 0, 'invalid duration')
    require(doc.get('version') == 1 and 0.0001 <= doc['fixed_dt'] <= 0.05
            and math.isclose(doc['sim_t'], doc['frame'] * doc['fixed_dt'], rel_tol=1e-6), 'bad simulation clock')
    for key in ('state_hash', 'input_hash'):
        require(isinstance(doc.get(key), str) and bool(re.fullmatch('[0-9a-f]{16}', doc[key])),
                f'invalid {key}')
    require(doc['maxima']['void_recoveries'] == 0, 'void recovery during run')
    checkpoints = doc['milestones']
    require([p['id'] for p in checkpoints] == [f'M{i}' for i in range(12)],
            'incomplete or out-of-order chapter checkpoints')
    times = [p['frame'] for p in checkpoints]
    require(0 < times[0] and times == sorted(set(times)) and times[-1] <= doc['frame'],
            'invalid checkpoint frame numbers')
    require({'Name', 'Race', 'Special', 'TagSkills', 'Traits'} <= set(doc['hooks']), 'character creation skipped')
    quest = doc['quests']['VCG02']
    require(doc['quests']['VCG01']['completed'] is True and quest['completed'] is True
            and {10, 20, 30, 50, 60} <= set(quest['completed_objectives']), 'tutorial incomplete')
    require(doc['bottles'] >= 3 and doc['shots'] >= 3 and doc['tutorial_weapon']
            and doc['guide_package'] and 64 <= doc['sunny_distance'] < math.inf,
            'missing target practice or escort')
    targets = doc['gecko_targets']
    killed = doc.get('geckos_killed_by_player') or []
    bottles = doc.get('broken_bottles', [])
    require(len(set(bottles)) == len(bottles) == doc['bottles'] and not set(bottles).intersection(targets),
            'missing or repeated broken target references')
    require(all(type(ref) is int and 0 < ref < 2**32 for ref in [*targets, *killed, *bottles, *doc['gecko_deaths']]),
            'invalid chapter reference')
    require(len(set(targets)) == len(targets) == doc['geckos'] and len(targets) >= 8
            and sorted(targets) == sorted(doc['gecko_deaths']) and killed
            and len(set(killed)) == len(killed) and set(killed) <= set(targets),
            'missing quest targets or no player combat')
    if route != 'ch1':
        validate_campaign(doc, route, times[-1])


def validate_replay(original: dict, replay: dict) -> None:
    for key in ('route', 'seed', 'frame', 'fixed_dt', 'state_hash', 'input_hash', 'quests',
                'gecko_targets', 'gecko_deaths', 'geckos_killed_by_player', 'broken_bottles', 'bottles', 'shots',
                'guide_package', 'tutorial_weapon'):
        require(original[key] == replay[key], f'replay differed at {key}')
    require(original.get('campaign') == replay.get('campaign'), 'different campaign evidence')
    require([m['frame'] for m in original['milestones']] == [m['frame'] for m in replay['milestones']],
            'different chapter timing')


def autosave_state(profile: Path) -> list[dict]:
    """Check both durable generations written by this route's private profile."""
    files = sorted(profile.glob('*/autosave.json*'), key=lambda path: path.name)
    require([p.name for p in files] == ['autosave.json', 'autosave.json.bak']
            and files[0].parent == files[1].parent, 'expected one autosave and its backup')
    generations = []
    for path in files:
        raw = path.read_bytes()
        payload, marker, tail = raw.rpartition(b',\n  "fnv1a64": "')
        require(marker and payload, 'missing autosave checksum')
        checksum = 0xcbf29ce484222325
        for byte in payload:
            checksum = (checksum ^ byte) * 0x100000001b3 & 0xffffffffffffffff
        require(tail == f'{checksum:016x}"\n}}\n'.encode(), 'autosave checksum mismatch')
        state = json.loads(raw)
        require(type(state['version']) is int and state['version'] >= 15 and state['cell_spec']
                and state['saved_at_unix'] > 0, 'missing autosave state')
        del state['fnv1a64'], state['saved_at_unix']
        generations.append(state)
    require(generations[0]['play_time_secs'] >= generations[1]['play_time_secs'],
            'reversed autosave generations')
    return generations


def validate_tape(path: Path, doc: dict) -> dict:
    frame = 0
    checkpoints = 0
    last = None
    checksum = 0xcbf29ce484222325
    with path.open('rb') as stream:
        for i, line in enumerate(stream):
            for byte in line:
                checksum = (checksum ^ byte) * 0x100000001b3 & 0xffffffffffffffff
            row = json.loads(line)
            if i == 0:
                require(row['version'] == 1 and row['human'] is False and row['route'] == doc['route']
                        and row['seed'] == doc['seed'] and row['fixed_dt'] == doc['fixed_dt'], 'wrong input header')
                continue
            require(last is None, 'input after trailer')
            if isinstance(row, list):
                require(len(row) in (2, 8) and row[0] == frame + 1, 'missing or non-controller input')
                if len(row) == 2:
                    require(type(row[1]) is int and 1 <= row[1] <= 300, 'invalid idle run')
                    frame += row[1]
                else:
                    require(all(-1 <= x <= 1 for x in row[1:5]) and all(0 <= x <= 1 for x in row[5:7])
                            and type(row[7]) is int and 0 <= row[7] < 32768, 'invalid pad sample')
                    frame += 1
            else:
                require(isinstance(row, dict) and row['frame'] == frame and type(row['state_hash']) is int,
                        'invalid checkpoint')
                if 'exit' in row:
                    last = row
                else:
                    checkpoints += 1
                    require(frame == 300 * checkpoints, 'missing replay checkpoint')
    require(last and last['exit'] == 0 and last['frame'] == doc['frame']
            and checkpoints >= (frame - 1) // 300 and last['state_hash'] == int(doc['state_hash'], 16),
            'incomplete recording or different final state')
    require(f'{checksum:016x}' == doc['input_hash'], 'wrong input file fingerprint')
    return {'checkpoints': checkpoints, 'sha256': fingerprint(path)}


def parse_sample(text: str, n: int | None) -> dict:
    lines = [line for line in text.splitlines() if line.startswith('FRAME_SAMPLE ')]
    require(len(lines) == 1, 'expected one completed frame benchmark')
    stats = {k: float(v) for k, v in (t.split('=', 1) for t in lines[0].split()[1:])}
    require(all(math.isfinite(v) and v >= 0 for v in stats.values()), 'invalid measurements')
    require(stats['frames'].is_integer() and stats['frames'] > 0 and stats['warmup'] == 60
            and (n is None or stats['frames'] == n) and stats['seconds'] > 0 and stats['fps'] > 0,
            'incomplete sample')
    require(abs(stats['frames'] / stats['fps'] - stats['seconds']) <= 0.001 + stats['seconds'] * 0.0051 / stats['fps'],
            'inconsistent clock measurements')
    require(stats['p50_ms'] <= stats['p95_ms'] <= stats['p99_ms'] <= stats['max_ms'],
            'invalid frame time quantiles')
    require(stats['over_50ms'].is_integer() and stats['over_50ms'] <= stats['frames'], 'invalid stall count')
    phases = ('max_before_draw_ms', 'max_draw_ms', 'max_swap_ms')
    if any(key in stats for key in (*phases, 'max_sample', 'max_input_frame', 'max_cell_id')):
        require(all(k in stats for k in phases) and 'max_sample' in stats
                and stats['max_sample'].is_integer() and 1 <= stats['max_sample'] <= stats['frames'],
                'missing or invalid longest sample')
        require(abs(sum(stats[k] for k in phases) - stats['max_ms']) <= 0.007,
                'longest interval differs from phase times')
        subphases = ('max_driver_ms', 'max_door_ms', 'max_stream_ms')
        if any(k in stats for k in subphases):
            require(all(k in stats for k in subphases)
                    and sum(stats[k] for k in subphases) <= stats['max_before_draw_ms'] + 0.003,
                    'partial or impossible pre-draw breakdown')
        if 'max_input_frame' in stats:
            require(stats['max_input_frame'].is_integer() and stats['max_input_frame'] > 0,
                    'invalid input frame for the longest interval')
    return stats


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--binary', required=True, type=Path)
    p.add_argument('--data', required=True, type=Path)
    p.add_argument('--out', required=True, type=Path, help='new directory outside the game data')
    p.add_argument('--group', choices=('components', 'routes', 'frames', 'all'), default='all')
    p.add_argument('--route', choices=ROUTES, action='append', help='limit controller checks')
    p.add_argument('--seed', type=int, default=42)
    p.add_argument('--render-replay', action='store_true',
                   help='render every replay frame and measure world swaps including cell changes')
    p.add_argument('--frames', type=int, default=3600)
    p.add_argument('--timeout', type=int, default=3600, help='wall time limit per process, seconds')
    p.add_argument('--tier', choices=('handheld', 'desktop'), default='handheld')
    p.add_argument('--lang', choices=('auto', 'zh', 'en'), default='auto',
                   help='interface language, independent of the game master translation')
    args = p.parse_args()
    binary, data, out = (x.expanduser().resolve() for x in (args.binary, args.data, args.out))
    if not binary.is_file() or not data.is_dir() or out == data or data in out.parents:
        p.error('check binary, data and output paths')
    if args.timeout <= 0 or not 1 <= args.frames <= 1_000_000 or not 0 <= args.seed < 2**64:
        p.error('invalid timeout, frame count or seed')
    if out.exists():
        p.error('use a new evidence directory for each run')
    out.mkdir(parents=True)
    report = {'binary_sha256': fingerprint(binary), 'host': platform.platform(),
              'tier': args.tier, 'lang': args.lang, 'group': args.group, 'checks': {}, 'automated_pass': False}
    manifest = data / '.openbryo/pack.json'
    if manifest.is_file():
        fields = json.loads(manifest.read_text(encoding='utf-8'))
        report['pack'] = {k: fields.get(k) for k in ('version', 'intro_video_bytes',
                          'voice_count', 'texture_count', 'mode', 'source_plugin')}
        report['pack']['manifest_sha256'] = fingerprint(manifest)
        report['pack']['cells'] = len(fields['cells'])
        if args.group in ('all', 'components') and fields['version'] >= 25:
            try:
                check_result = {'pass': True, 'evidence': inspect_cells(data)}
            except (OSError, ValueError, KeyError, TypeError, IndexError, struct.error, zlib.error) as e:
                check_result = {'pass': False, 'reason': str(e)}
            report['checks']['verify_cells'] = check_result
            print('verify_cells', 'PASS' if check_result['pass'] else 'FAIL', check_result.get('reason', ''), flush=True)
    width, height = ('640', '480') if args.tier == 'handheld' else ('1280', '720')

    def save():
        pending = out / 'summary.tmp'
        pending.write_text(json.dumps(report, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')
        pending.replace(out / 'summary.json')

    def check(label, flags, validate):
        folder = out / label
        folder.mkdir()
        profile = folder / 'profile'
        profile.mkdir()
        env = dict(os.environ, GIZLET_SAVE_DIR=str(profile), TMPDIR=str(folder))
        cmd = [str(binary), '--data', str(data), '--save-dir', str(profile), '--tier', args.tier,
               '--width', width, '--height', height, '--lang', args.lang, *flags]
        log = folder / 'run.log'
        item = {'args': flags, 'pass': False, 'log': str(log.relative_to(out))}
        report['checks'][label] = item
        save()
        started = time.monotonic()
        try:
            with log.open('wb') as f:
                r = subprocess.run(cmd, cwd=folder, stdin=subprocess.DEVNULL, stdout=f,
                                   stderr=subprocess.STDOUT, timeout=args.timeout, env=env)
            item['exit'] = r.returncode
            if r.returncode != 0 and (folder / 'route.json').is_file():
                failure = json.loads((folder / 'route.json').read_text(encoding='utf-8'))
                item['failure'] = {k: failure.get(k) for k in
                                   ('frame', 'result', 'reason', 'state_hash', 'campaign')}
            require(r.returncode == 0, f'engine exit {r.returncode}')
            item['evidence'] = validate(log.read_text(encoding='utf-8', errors='replace'))
            item['pass'] = True
        except (OSError, ValueError, KeyError, TypeError, subprocess.TimeoutExpired) as e:
            item['reason'] = str(e)
        item['wall_seconds'] = round(time.monotonic() - started, 3)
        print(label, 'PASS' if item['pass'] else 'FAIL', item.get('reason', ''), flush=True)
        save()
        return item.get('evidence')

    if args.group in ('components', 'all'):
        for suite, marker in COMPONENTS.items():
            # M7a audits raw record counts. The standalone path explicitly returns
            # after opening its manifest and running the synthetic checks.
            if suite == 'm7' and manifest.is_file() and not (data / fields['source_plugin']).is_file():
                marker = f"[PASS] Packed schema v{fields['version']} opened cleanly"
            if suite == 'm9b' and manifest.is_file():
                marker = 'Milestone M9b packed checks PASSED'
            def verify_component(text):
                require(marker in text, f'missing completion marker {marker}')
                if suite == 'm7':
                    require('[PASS] Synthetic SCRV' in text, 'missing script and navigation checks')
                if suite == 'script-director' and (not manifest.is_file() or fields['version'] >= 35):
                    require('[PASS] Conditional QSDT results' in text, 'missing independent quest entry checks')
                    require(text.count('[PASS] Door returned ') >= 2, 'missing normal or holdout inventory transfer')
                    require('[PASS] Three simultaneous GameMode listeners' in text, 'missing message isolation checks')
                    require('[PASS] Three authored weapon firing scripts' in text, 'missing weapon event checks')
                if suite == 'engine-b2':
                    require('companion+SaveData OK' in text, 'missing cross-world companion restoration')
                if suite == 'm7b' and manifest.is_file():
                    require('[PASS 6/8]' in text and '[PASS 7/8]' in text and '10 exact hits' in text,
                            'missing real packed actor lookups or streaming')
                require('panicked at' not in text and '[FAIL' not in text, 'failure in component log')
                return [line for line in text.splitlines() if marker in line or 'skipped' in line.lower()
                        or '[SKIP]' in line or '[PASS] Conditional QSDT results' in line
                        or '[PASS] Three authored weapon firing scripts' in line
                        or '[PASS] Door returned ' in line or '[PASS] Three simultaneous GameMode listeners' in line
                        or 'synthetic' in line.lower() or 'exact hits' in line]
            check(suite, ['--test-' + suite], verify_component)
    if args.group in ('frames', 'all'):
        for cell in ('GSDocMitchellHouse', 'Goodsprings'):
            check('frames-' + cell, ['--cell', cell, '--no-audio', '--bench-frames', str(args.frames)],
                  lambda text: parse_sample(text, args.frames))
    if args.group in ('routes', 'all'):
        for route in dict.fromkeys(args.route or ROUTES):
            if manifest.is_file() and route in NARRATION:
                try:
                    tables = faction_data(manifest.parent, fields['version'])
                    require(report['pack'].setdefault('campaign_tables', tables) == tables,
                            'campaign data changed during acceptance')
                except (OSError, ValueError, struct.error) as exc:
                    reason = str(exc)
                    report['checks'][route + '-data'] = {'pass': False, 'reason': reason}
                    print(route, 'FAIL', reason, flush=True)
                    continue
            tape = out / (route + '.obinput')
            original = None
            recorded_sha = None
            recorded_saves = None
            for mode in ('autoplay', 'replay'):
                name = f'{route}-{mode}'
                evidence = out / name / 'route.json'
                flags = ['--autoplay', route, '--autoplay-seed', str(args.seed),
                         '--record' if mode == 'autoplay' else '--replay', str(tape),
                         '--autoplay-report', str(evidence)]
                if mode == 'replay' and args.render_replay:
                    flags += ['--autoplay-present', '1']

                def verify_route(_text):
                    nonlocal recorded_saves
                    doc = json.loads(evidence.read_text(encoding='utf-8'))
                    validate_report(doc, route, mode, args.seed)
                    tape_info = validate_tape(tape, doc)
                    saves = autosave_state(evidence.parent / 'profile')
                    if mode == 'autoplay':
                        recorded_saves = saves
                    else:
                        require(recorded_saves == saves, 'autosave state changed during replay')
                    tape_info['autosaves'] = [dict(cell=s['cell_spec'], seconds=s['play_time_secs']) for s in saves]
                    if mode == 'replay':
                        require(recorded_sha == tape_info['sha256'], 'recording changed during replay')
                        validate_replay(original, doc)
                    if mode == 'replay' and args.render_replay:
                        sample = parse_sample(_text, None)
                        require(0 < sample['frames'] <= doc['frame'] and sample.get('peak_rss_mib', 0) > 0,
                                'missing rendered world frames or peak memory')
                        if 'max_sample' in sample:
                            require(0 < sample.get('max_input_frame', 0) <= doc['frame'],
                                    'longest interval outside the replay')
                        tape_info['rendered_world'] = sample
                    return dict(tape=tape_info, **{k: doc[k] for k in ('route', 'frame', 'sim_t', 'fixed_dt',
                                'state_hash', 'input_hash', 'seed', 'geckos', 'bottles', 'shots')})

                captured = check(name, flags, verify_route)
                if mode == 'autoplay':
                    if not captured:
                        break
                    recorded_sha = captured['tape']['sha256']
                    original = json.loads(evidence.read_text(encoding='utf-8'))
    report['automated_pass'] = bool(report['checks']) and all(c['pass'] for c in report['checks'].values())
    report['release_review_required'] = True
    report['routes_selected'] = list(dict.fromkeys(args.route or ROUTES)) if args.group in ('routes', 'all') else []
    save()
    print(out / 'summary.json')
    return 0 if report['automated_pass'] else 1


if __name__ == '__main__':
    sys.exit(main())
