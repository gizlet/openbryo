#!/usr/bin/env python3
"""The runner must never treat missing or unrelated evidence as a route pass."""
import io
import json
from pathlib import Path
import struct
import tempfile
import unittest
import zlib
from unittest.mock import Mock, patch

from acceptance import autosave_state, faction_data, parse_sample, validate_replay, validate_report, validate_tape
from verify_cells import (archive_headers, campaign_tables, read_activation_index, read_destruction_index,
                          read_dialogue_areas, read_dialogue_table, read_door_index, read_global_index,
                          read_patrol_index, validate_cell)


class AcceptanceTests(unittest.TestCase):
    def setUp(self):
        self.doc = {
            'route': 'ch1', 'frame': 700, 'seed': 42, 'mode': 'autoplay',
            'sim_t': 700 / 30, 'fixed_dt': 1 / 30, 'pass': True, 'result': 'PASS', 'version': 1,
            'input_hash': '0123456789abcdef', 'guide_package': 123, 'sunny_distance': 15000,
            'hooks': ['Name', 'Race', 'Special', 'TagSkills', 'Traits'], 'shots': 9,
            'tutorial_weapon': 42, 'gecko_targets': list(range(11, 19)), 'gecko_deaths': list(range(11, 19)),
            'geckos_killed_by_player': [11], 'broken_bottles': [31, 32, 33],
            'maxima': {'void_recoveries': 0}, 'state_hash': 'abcd0123abcd0123',
            'milestones': [{'id': f'M{i}', 'frame': 20 * (i + 1)} for i in range(12)],
            'quests': {'VCG01': {'completed': True}, 'VCG02': {'completed': True,
                       'completed_objectives': [10, 20, 30, 50, 60]}}, 'bottles': 3, 'geckos': 8,
        }

    def test_manifest_requires_consistent_archive_generations_and_counts(self):
        def archive(name, version, count):
            path = Mock()
            path.name = name
            path.open.return_value = io.BytesIO(struct.pack('<8sII', b'OBVOX01\0', version, count))
            path.stat.return_value.st_size = 16
            return path
        def check(version, count, size):
            root = Mock()
            root.glob.side_effect = lambda pattern: [archive('voices.obvox', version, count)] if pattern == 'voices*.obvox' else []
            return archive_headers(root, dict(version=34, voices_bytes=size, voice_count=2))
        self.assertEqual(check(34, 2, 16)['voices.obvox'], 2)
        for invalid in [(33, 2, 16), (34, 3, 16), (34, 2, 17)]:
            with self.assertRaises(ValueError):
                check(*invalid)

    def test_door_index_requires_ordered_nonzero_placements(self):
        def make(a, b, c, d):
            return struct.pack('<8s7I', b'OBDRB01\0', 1, 2, a, b, c, d, 0)
        valid = make(1, 3, 2, 3)
        self.assertEqual(read_door_index(valid), 2)
        for bad in (valid[:-1], valid + b'?', b'?' + valid[1:], make(2, 3, 1, 3),
                    make(1, 2, 1, 4), make(0, 2, 1, 3), make(1, 3, 2, 0)):
            with self.assertRaises(ValueError):
                read_door_index(bad)

    def test_patrol_actions_need_complete_scripts_and_references(self):
        header = struct.pack('<8sIIBIIII', b'OBPAT01\0', 1, 42, 0, 1, 63, 64, 1)
        script = struct.pack('<4I', 64, 0, 0, 3) + b'abc' + struct.pack('<II', 1, 14)
        crc = bytes(4)
        good = header + script + crc
        self.assertEqual(read_patrol_index(good), 1)
        for bad in [good[:i] for i in range(len(good))] + [good + b'?', header + bytes(16) + crc,
                    header + script[:-8] + struct.pack('<I', 2**32-1) + crc,
                    good[:16] + b'\x02' + good[17:]]:
            with self.assertRaises(ValueError):
                read_patrol_index(bad)
        header_v2 = struct.pack('<8sIIBIIII', b'OBPAT02\0', 1, 42, 0, 1, 63, 64, 1)
        links = struct.pack('<IIIII', 2, 70, 71, 80, 81)
        good_v2 = header_v2 + script + links + crc
        self.assertEqual(read_patrol_index(good_v2), 1)
        for bad in (header_v2 + script + crc,
                    header_v2 + script + struct.pack('<III', 1, 70, 0) + crc,
                    header_v2 + script + struct.pack('<IIIII', 2, 80, 81, 70, 71) + crc,
                    good_v2[:-1], good_v2 + b'?'):
            with self.assertRaises(ValueError):
                read_patrol_index(bad)

    def test_dialogue_tables_keep_signed_positions_and_check_flags(self):
        def make(magic, rows):
            return struct.pack('<8sI', magic, len(rows)) + b''.join(rows) + bytes(4)
        package = lambda fov, flag: struct.pack('<IfIII', 7, fov, 2, 0, flag)
        groups = [struct.pack('<IIIi', 7, 9, 42, -1), struct.pack('<IIIi', 7, 9, 43, 2)]
        share = make(b'OBINF01\0', groups)
        self.assertEqual(read_dialogue_table(share, False), 2)
        self.assertEqual(read_dialogue_table(make(b'OBPKD01\0', [package(70, 1)]), True), 1)
        for bad in [[package(float('nan'), 0)], [package(361, 0)], [package(0, 2)], [package(90, 0)]*2]:
            with self.assertRaises(ValueError):
                read_dialogue_table(make(b'OBPKD01\0', bad), True)
        for bad in [share[:-1], share + b'?', make(b'OBINF01\0', [bytes(16)])]:
            with self.assertRaises(ValueError):
                read_dialogue_table(bad, False)

    def test_optional_dialogue_areas_check_order_operands_and_crc(self):
        def table(rows):
            data = struct.pack('<8sI', b'OBPLA01\0', len(rows))
            data += b''.join(struct.pack('<IiIi', *row) for row in rows)
            data += struct.pack('<I', 99)  # Runtime compares this to OBIDX.
            return data + struct.pack('<I', zlib.crc32(data))

        rows = [(11, 0, 0xa46cc, 0), (12, 1, 200, 0), (13, 2, 0, 512), (14, 3, 0, 123),
                (15, 4, 20, 50), (16, 5, 28, 0), (17, 6, 0, 1200), (18, 7, 0, 0)]
        good = table(rows)
        self.assertEqual(read_dialogue_areas(good), len(rows))
        self.assertEqual(read_dialogue_areas(table([])), 0)
        for row in ((0, 0, 1, 0), (8, 0, 0, 256), (8, 1, 0, 256), (8, 4, 0, 256),
                    (8, 5, 29, 256), (8, 6, 1, 256), (8, -1, 0, 256), (8, 8, 0, 256), (8, 0, 3, -1)):
            with self.assertRaises(ValueError):
                read_dialogue_areas(table([row]))
        for bad in (table(rows[::-1]), table(rows[:1] * 2), good[0:10], good[0:-1], good + b'x',
                    good.replace(b'OBPLA01', b'OBPLA02'), good[:8] + bytes([255])*4 + good[12:],
                    good[:-1] + bytes([good[-1] ^ 1])):
            with self.assertRaises(ValueError):
                read_dialogue_areas(bad)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            file = root / 'dialogue_areas.bin'
            self.assertNotIn(file.name, campaign_tables(root))
            file.write_bytes(good)
            self.assertEqual(campaign_tables(root)[file.name], len(rows))
            file.write_bytes(good[:-4])
            with self.assertRaises(ValueError):
                campaign_tables(root)

    def test_destruction_table_requires_ordered_stages_and_exact_placement_base(self):
        def table(slot=0, base=51, length=3):
            header = struct.pack('<8sIIiBB', b'OBDST01\0', 1, 51, 50, 1, 1)
            stage = struct.pack('<BBBBiIIiB', 45, slot, 1, 5, 10, 0, 0, 0, 1)
            model = struct.pack('<I', length) + b'nif' + struct.pack('<I', 0)
            return header + stage + model + struct.pack('<5I', 1, 123, base, 0, 0)
        good = table()
        self.assertEqual(read_destruction_index(good), 1)
        for bad in [table(1), table(base=42), table(length=0xffffffff), good[:-1], good+b'x']:
            with self.assertRaises(ValueError):
                read_destruction_index(bad)

    def test_temporary_destruction_requires_a_distinct_owner_and_damageable_base(self):
        def table(rows, hp=50, flags=5, count=None):
            header = struct.pack('<8sIIiBB', b'OBDST02\0', 1, 51, hp, 1, 1)
            stage = struct.pack('<BBBBiIIiBI', 45, 0, 1, flags, 10, 0, 0, 0, 0, 0)
            placements = struct.pack('<5I', 1, 123, 51, 0, len(rows) if count is None else count)
            return header + stage + placements + b''.join(struct.pack('<III', *r) for r in rows) + bytes(4)

        rows = [(101, 51, 901), (103, 51, 901)]
        good = table(rows)
        self.assertEqual(read_destruction_index(good), 1)
        for bad in (table([]), table(rows[::-1]), table(rows[:1] * 2), table(rows, hp=0),
                    table(rows, flags=8), table(rows, count=0xffffffff), good[:-1], good + b'x',
                    good.replace(b'OBDST02', b'OBDST01'), good.replace(b'OBDST02', b'OBDST03')):
            with self.assertRaises(ValueError):
                read_destruction_index(bad)
        for row in ((0, 51, 901), (123, 51, 901), (51, 51, 901), (101, 52, 901), (101, 51, 0)):
            with self.assertRaises(ValueError):
                read_destruction_index(table([row]))

    def test_optional_activation_table_checks_framing_and_each_idle_guard(self):
        def table(ids=(1, 2), op=0, func=304, run_on=0, ref=0, value=1., count=1, idle=10):
            return (struct.pack('<8sII', b'OBACT01\0', len(ids), 2)
                    + b''.join(struct.pack('<II', base, 3) for base in ids)
                    + struct.pack('<IIBfH4I', 9, count, op, value, func, 0, 0, run_on, ref)
                    + struct.pack('<III', idle, 0, 0))

        good = table()
        self.assertEqual(read_activation_index(good), 2)
        self.assertEqual(read_activation_index(table(run_on=2, ref=14)), 2)
        for bad in (good[:12], good[:-1], good + b'x', table(ids=(1, 1)), table(ids=(0,)),
                    table(op=1), table(op=192), table(op=4, value=0.), table(value=float('nan')),
                    table(func=0), table(run_on=2), table(run_on=5), table(idle=9), table(count=129)):
            with self.assertRaises(ValueError):
                read_activation_index(bad)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.assertNotIn('activation.bin', campaign_tables(root))
            (root / 'activation.bin').write_bytes(good)
            self.assertEqual(campaign_tables(root)['activation.bin'], 2)
            (root / 'activation.bin').write_bytes(good[:-1])
            with self.assertRaises(ValueError):
                campaign_tables(root)

    def test_campaign_preflight_rejects_missing_and_empty_tables(self):
        tables = dict.fromkeys(('door_bases.bin', 'patrol.bin', 'package_dialogue.bin',
                                'shared_infos.bin', 'destruction.bin'), 5)
        with patch('acceptance.campaign_tables', return_value=tables), patch('acceptance.fingerprint', return_value='sum'):
            self.assertEqual(faction_data(Path('.'), 35)['shared_infos.bin']['count'], 5)
            with self.assertRaises(ValueError):
                faction_data(Path('.'), 34)
            for name in tables:
                for value in (None, 0):
                    tables[name] = value
                    with self.assertRaisesRegex(ValueError, name):
                        faction_data(Path('.'), 35)
                tables[name] = 5

    def test_cell_index_checks_independent_actor_stream_and_identity(self):
        record = struct.pack('<II', 17, 19) + b'geometry'
        header = struct.pack('<8sI', b'OBCEL01\0', 33)
        z = zlib.compressobj()
        pre = z.compress(header) + z.flush(zlib.Z_FULL_FLUSH)
        block = z.compress(record) + z.flush(zlib.Z_FULL_FLUSH)
        stream = pre + block + z.flush()
        envelope = struct.pack('<4sI', b'OBC9', len(header + record)) + stream
        row = struct.pack('<8I', 17, 19, 0, 0, 8 + len(pre), len(block), len(record), zlib.crc32(record))
        blob = envelope + row + struct.pack('<II8s', zlib.crc32(row), 1, b'OBSEEK1\0')
        index = struct.pack('<8sIIH4sIIII', b'OBACM01\0', 1, 1, 4, b'tile', 1, 17, 19, 0)
        self.assertTrue(validate_cell(blob, 33, read_global_index(index)['tile']))
        for bad in (blob[:-1], blob[:-17] + b'?' + blob[-16:], envelope):
            with self.assertRaises(ValueError):
                validate_cell(bad, 33, {(17, 19)})
        with self.assertRaises(ValueError):
            validate_cell(blob, 33, {(17, 21)})
        with self.assertRaises(ValueError):
            read_global_index(index[:-1])

    def test_clock_and_count(self):
        sample = ('FRAME_SAMPLE frames=10 warmup=60 seconds=1 fps=10 p50_ms=100 '
                  'p95_ms=100 p99_ms=100 max_ms=100 over_50ms=10')
        self.assertEqual(parse_sample(sample, 10)['fps'], 10)
        for text in ('[PASS] 60 FPS', sample + '\n' + sample, sample.replace('p95_ms=100', 'p95_ms=0'),
                     sample.replace('fps=10', 'fps=nan'), sample.replace('frames=10', 'frames=5')):
            with self.assertRaises(ValueError):
                parse_sample(text, 10)

    def test_peak_time_belongs_to_a_single_interval_in_the_sample(self):
        message = ('FRAME_SAMPLE frames=10 warmup=60 seconds=1 fps=10 p50_ms=100 '
                   'p95_ms=100 p99_ms=100 max_ms=100 over_50ms=10 max_sample=1 '
                   'max_input_frame=321 max_before_draw_ms=70.001 max_draw_ms=29 max_swap_ms=1')
        self.assertEqual(parse_sample(message, 10)['max_input_frame'], 321)
        breakdown = message + ' max_driver_ms=3 max_stream_ms=2 max_door_ms=65'
        self.assertEqual(parse_sample(breakdown, 10)['max_door_ms'], 65)
        for bad in (message + ' max_driver_ms=1', breakdown.replace('max_door_ms=65', 'max_door_ms=66')):
            with self.assertRaises(ValueError):
                parse_sample(bad, 10)
        for before, after in [('max_sample=1', 'max_sample=11'), ('max_sample=1', 'max_sample=0'),
                              ('max_swap_ms=1', ''), ('max_draw_ms=29', 'max_draw_ms=70'),
                              ('max_input_frame=321', 'max_input_frame=0')]:
            with self.assertRaises(ValueError):
                parse_sample(message.replace(before, after), 10)

    def test_chapter_cannot_pass_on_script_output(self):
        validate_report(self.doc, 'ch1', 'autoplay', 42)
        for patch in ({'result': 'TIMEOUT'}, {'mode': 'stage-sweep'}, {'route': 'ncr'}, {'seed': 51},
                      {'milestones': self.doc['milestones'][:-1]}, {'maxima': {'void_recoveries': 1}},
                      {'quests': {'VCG01': {'completed': True}, 'VCG02': {'completed': False}}},
                      {'geckos': 0}, {'gecko_deaths': [11, 13]}, {'bottles': 2}, {'shots': 2},
                      {'geckos_killed_by_player': []}, {'broken_bottles': [31, 31, 32]},
                      {'geckos': 2, 'gecko_targets': [11, 12], 'gecko_deaths': [11, 12]},
                      {'geckos_killed_by_player': [11, 11]}, {'broken_bottles': [0, 32, 33]},
                      {'broken_bottles': [11, 32, 33]}, {'broken_bottles': [31, 32, 33, 33]},
                      {'quests': {'VCG01': {'completed': True}, 'VCG02': {
                          'completed': True, 'completed_objectives': [10, 20, 30]}}},
                      {'input_hash': None}, {'sim_t': 42}, {'hooks': ['Special']}):
            with self.assertRaises(ValueError, msg=str(patch)):
                validate_report({**self.doc, **patch}, 'ch1', 'autoplay', 42)

    def test_town_requires_pete_delivery_then_raid(self):
        town = dict(recruits={'10': 310, '20': 320, '30': 330, '40': 340, '45': 350},
                    dynamite_frame=360, raid_frame=600)
        campaign = dict(complete=True, town=town, quests=[dict(edid='VMS16', stage=100, objective=70, objective_frame=600, frame=650)],
                        battle_objectives=[dict(objective=o, frame=f) for o, f in
                                           zip([10, 50, 60, 65, 70], [300, 400, 450, 550, 600])])
        doc = dict(self.doc, route='goodsprings', campaign=campaign)
        validate_report(doc, 'goodsprings', 'autoplay', 42)
        for changes in (dict(dynamite_frame=None), dict(dynamite_frame=339), dict(raid_frame=0),
                        dict(recruits={'10': 310, '40': 340})):
            campaign['town'] = dict(town, **changes)
            with self.assertRaises(ValueError):
                validate_report(doc, 'goodsprings', 'autoplay', 42)

    def test_faction_requires_its_own_ordered_ending(self):
        ending = dict(battle='VHDLegionBattle', story_state=62, topic='VEndingCLCaesarDead',
                      faction_frame=633, conclusion_frame=677, screen_frame=700)
        quests = [dict(edid=q, objective=10, objective_frame=f-10, stage=100, frame=f) for q, f in
                  zip(['VMQ01', 'VMQTops', 'VMQ02', 'VHDLegionBattle'], [270, 310, 390, 600])]
        campaign = dict(complete=True, quests=quests, ending=ending,
                        battle_objectives=[dict(objective=o, frame=f) for o, f in
                                           zip([10, 20, 41], [410, 480, 560])])
        doc = dict(self.doc, route='legion', campaign=campaign)
        validate_report(doc, 'legion', 'autoplay', 42)
        # The same quest may already be active during the previous one.
        quests[2]['objective_frame'] = 285
        validate_report(doc, 'legion', 'autoplay', 42)
        for seen in (None, True, 239, 390, 391):
            changed = [*quests[:2], dict(quests[2], objective_frame=seen), quests[3]]
            with self.assertRaises(ValueError):
                validate_report(dict(doc, campaign=dict(campaign, quests=changed)), 'legion', 'autoplay', 42)
        for patch in (dict(ending=None), dict(quests=quests[1:]), dict(battle_objectives=[]),
                      dict(ending=dict(ending, topic='VEndingNCR')), dict(ending=dict(ending, story_state=65)),
                      dict(ending=dict(ending, faction_frame=300)), dict(ending=dict(ending, screen_frame=650))):
            with self.assertRaises(ValueError):
                validate_report(dict(doc, campaign=dict(campaign, **patch)), 'legion', 'autoplay', 42)

    def test_house_pledge_requires_its_own_earlier_frame(self):
        names = ['VMQ01', 'VMQTops', *[f'VMQHouse{i}' for i in range(1, 9)], 'VHDHouseBattle']
        quests = [dict(edid=name, objective=10, objective_frame=250 + i * 30,
                       stage=100, frame=270 + i * 30) for i, name in enumerate(names)]
        alliance = dict(quests[4], first_objective=40, first_objective_frame=315,
                        pledge_objective=45, pledge_frame=365, objective=42)
        quests[4] = alliance
        ending = dict(battle='VHDHouseBattle', story_state=63, topic='VEndingMrHouse',
                      faction_frame=600, conclusion_frame=640, screen_frame=695)
        campaign = dict(complete=True, quests=quests, ending=ending,
                        battle_objectives=[dict(objective=o, frame=545 + i * 3)
                                           for i, o in enumerate([10, 20, 30, 40, 50, 90])])
        doc = dict(self.doc, route='house', campaign=campaign)
        validate_report(doc, 'house', 'autoplay', 42)
        for patch in (dict(pledge_objective=42), dict(pledge_objective=25),
                      dict(pledge_frame=True), dict(pledge_frame=314), dict(pledge_frame=315),
                      dict(pledge_frame=370), dict(pledge_frame=390), dict(first_objective_frame=239),
                      dict(first_objective_frame=371), dict(first_objective=None)):
            quests[4] = dict(alliance, **patch)
            with self.assertRaises(ValueError, msg=str(patch)):
                validate_report(doc, 'house', 'autoplay', 42)
        for field in ('pledge_objective', 'pledge_frame', 'first_objective', 'first_objective_frame'):
            quests[4] = {k: v for k, v in alliance.items() if k != field}
            with self.assertRaises(ValueError, msg=field):
                validate_report(doc, 'house', 'autoplay', 42)
        quests[4] = dict(alliance, objective=45, objective_frame=365)
        validate_report(doc, 'house', 'autoplay', 42)

    def test_autosave_generation_order_and_checksum(self):
        def save(name, seconds, date=100, hp=102):
            state = dict(version=15, cell_spec='test', play_time_secs=seconds, saved_at_unix=date, hp=hp)
            body = json.dumps(state)[:-1].encode()
            h = 0xcbf29ce484222325
            for byte in body:
                h = (h ^ byte) * 0x100000001b3 & 0xffffffffffffffff
            path = Mock()
            path.name, path.parent = name, 'profile'
            path.read_bytes.return_value = body + f',\n  "fnv1a64": "{h:016x}"\n}}\n'.encode()
            return path
        def states(*rows):
            profile = Mock()
            profile.glob.return_value = list(rows)
            return autosave_state(profile)
        a, b = 'autosave.json', 'autosave.json.bak'
        original = states(save(a, 2), save(b, 1))
        self.assertEqual(original, states(save(a, 2, date=300), save(b, 1, date=200)))
        self.assertNotEqual(original, states(save(a, 2), save(b, 1, hp=99)))
        corrupt = save(b, 1)
        corrupt.read_bytes.return_value = corrupt.read_bytes.return_value.replace(b'102', b'101', 1)
        for pair in [(save(a, 2),), (save(a, 1), save(b, 2)), (save(a, 2), corrupt)]:
            with self.assertRaises(ValueError):
                states(*pair)

    def test_input_stream_requires_regular_checkpoints_and_trailer(self):
        header = dict(version=1, route='ch1', seed=42, fixed_dt=1/30, human=False)
        trailer = dict(frame=700, state_hash=int(self.doc['state_hash'], 16), exit=0)
        rows = [header, [1, 300], dict(frame=300, state_hash=1), [301, 300],
                dict(frame=600, state_hash=2), [601, 100], trailer]
        def verify(data):
            body = b''.join((json.dumps(x) + '\n').encode() for x in data)
            h = 0xcbf29ce484222325
            for byte in body:
                h = (h ^ byte) * 0x100000001b3 & 0xffffffffffffffff
            path = Mock()
            path.open.return_value = io.BytesIO(body)
            with patch('acceptance.fingerprint', return_value='test'):
                return validate_tape(path, dict(self.doc, input_hash=f'{h:016x}'))
        self.assertEqual(verify(rows)['checkpoints'], 2)
        for invalid in [rows[:-1], rows[:2] + rows[3:], [dict(header, human=True)] + rows[1:],
                        rows + [[701, 1]], rows[:-1] + [dict(trailer, exit=2)]]:
            with self.assertRaises(ValueError):
                verify(invalid)

    def test_replay_must_reach_same_final_state(self):
        replay = dict(self.doc, mode='replay')
        validate_replay(self.doc, replay)
        for key in ('route', 'seed', 'frame', 'fixed_dt', 'state_hash', 'input_hash', 'quests', 'campaign'):
            with self.assertRaises(ValueError, msg=key):
                validate_replay(self.doc, dict(replay, **{key: 'different'}))


if __name__ == '__main__':
    unittest.main()
