#!/usr/bin/env python3
"""Verify a local full-world pack and all optional actor seek records without loading meshes."""
from __future__ import annotations

import argparse
import collections
import json
import math
from pathlib import Path
import struct
import zlib


def check(condition, message):
    if not condition:
        raise ValueError(message)


def read_door_index(data):
    # The runtime verifies the trailing CRC with each destination from OBIDX.
    check(len(data) >= 20, 'truncated door index')
    magic, version, count = struct.unpack_from('<8sII', data)
    check(magic == b'OBDRB01\0' and version == 1, 'unknown door index')
    check(len(data) == 20 + count * 8 and count > 0, 'invalid door index length')
    previous = 0
    for ref, base in struct.iter_unpack('<II', data[16:-4]):
        check(ref > previous and base != 0, 'invalid placed door or base')
        previous = ref
    return count


def read_patrol_index(data):
    # Checksums also cover fields from OBIDX and are verified by the runtime.
    check(len(data) >= 24 and data[:8] in (b'OBPAT01\0', b'OBPAT02\0'), 'invalid patrol header')
    has_marker_links = data[:8] == b'OBPAT02\0'
    pos = 8
    end = len(data) - 4

    def take(length):
        nonlocal pos
        check(length <= end - pos, 'truncated patrol table')
        pos += length
        return memoryview(data)[pos - length:pos]

    def count():
        return struct.unpack('<I', take(4))[0]

    for fmt, label in (('<IB', 'repeat'), ('<II', 'link')):
        records = take(count() * struct.calcsize(fmt))
        previous = 0
        for owner, value in struct.iter_unpack(fmt, records):
            check(owner > previous and (value <= 1 if label == 'repeat' else value > 0),
                  'invalid patrol ' + label)
            previous = owner
    actions = count()
    previous = 0
    for _ in range(actions):
        marker, idle, topic, length = struct.unpack('<4I', take(16))
        check(marker > previous and (idle or topic or length), 'invalid patrol action')
        previous = marker
        if length:
            take(length)
            take(count() * 4)
    if has_marker_links:
        records = take(count() * 8)
        previous = 0
        for owner, target in struct.iter_unpack('<II', records):
            check(owner > previous and target > 0, 'invalid patrol marker link')
            previous = owner
    check(pos == end, 'extra patrol bytes')
    return actions


def read_dialogue_table(data, packages):
    magic, fmt = (b'OBPKD01\0', '<IfIII') if packages else (b'OBINF01\0', '<IIIi')
    check(len(data) >= 16 and data[:8] == magic, 'invalid dialogue table header')
    count, = struct.unpack_from('<I', data, 8)
    check(len(data) == 16 + count * struct.calcsize(fmt), 'incorrect dialogue table length')
    previous = 0
    for row in struct.iter_unpack(fmt, memoryview(data)[12:-4]):
        if packages:
            key, fov, _, _, say_to = row
            check(key > previous and math.isfinite(fov) and 0 <= fov <= 360 and say_to <= 1,
                  'invalid dialogue package')
        else:
            key, quest, info, _ = row
            check(key >= previous and key and quest and info, 'invalid shared dialogue membership')
        previous = key
    return count


DIALOGUE_AREA_LIMIT = 65536


def read_dialogue_areas(data):
    # The final CRC covers all preceding bytes, including the OBIDX binding
    # that the runtime verifies against the speaker and target package fields.
    check(len(data) >= 20 and data[:8] == b'OBPLA01\0', 'invalid dialogue areas header')
    count, = struct.unpack_from('<I', data, 8)
    check(count <= DIALOGUE_AREA_LIMIT and len(data) == 20 + count * 16,
          'invalid dialogue areas length')
    crc, = struct.unpack_from('<I', data, len(data) - 4)
    check(zlib.crc32(memoryview(data)[:-4]) == crc, 'invalid dialogue areas checksum')
    previous = 0
    for package, kind, target, radius in struct.iter_unpack('<IiIi', memoryview(data)[12:-8]):
        check(package > previous and radius >= 0 and 0 <= kind <= 7,
              'invalid dialogue area')
        if kind in (0, 1, 4):
            check(target != 0, 'missing dialogue area form')
        elif kind == 5:
            check(target <= 28, 'invalid dialogue area object type')
        else:
            check(target == 0, 'unexpected dialogue area operand')
        previous = package
    return count


def read_destruction_index(data):
    version = data[:8]
    check(20 <= len(data) <= 16 * 1024 * 1024 and version in (b'OBDST01\0', b'OBDST02\0'),
          'invalid destruction table header')
    end = len(data) - 4  # CRC binds the table to base record types and scripts in OBIDX.
    pos = 8

    def take(size):
        nonlocal pos
        check(size <= end - pos, 'truncated destruction table')
        pos += size
        return memoryview(data)[pos - size:pos]

    def number():
        return struct.unpack('<I', take(4))[0]

    bases = set()
    damageable = set()
    previous = 0
    for _ in range(number()):
        base, hp, _, stages = struct.unpack('<IiBB', take(10))
        check(base > previous and hp >= 0, 'invalid destruction profile')
        previous = base
        bases.add(base)
        health = 101
        supported = hp > 0 and stages > 0
        for index in range(stages):
            percent, slot, _, flags, rate, _, _, debris = struct.unpack('<BBBBiIIi', take(20))
            supported = supported and flags & ~7 == 0
            check(percent < health and slot == index and rate >= 0 and debris >= 0,
                  'invalid destruction stage')
            health = percent
            present = take(1)[0]
            check(present <= 1, 'invalid stage model flag')
            if present:
                take(number())
            take(number())
        if supported:
            damageable.add(base)
    previous = 0
    persistent = set()
    for _ in range(number()):
        ref, base, _ = struct.unpack('<III', take(12))
        check(ref > previous and base in bases, 'invalid destruction placement')
        persistent.add(ref)
        previous = ref
    if version == b'OBDST02\0':
        count = number()
        check(1 <= count <= 131072 and count * 12 == end - pos, 'invalid temporary placement count')
        # The runtime also binds the unique CELL, world/grid and model to OBIDX.
        # Some source cells belong to worlds omitted from the installed tile set.
        previous = 0
        for ref, base, cell in struct.iter_unpack('<III', take(count * 12)):
            check(ref > previous and ref not in persistent and ref not in bases
                  and base in damageable and cell != 0, 'invalid temporary destruction placement')
            previous = ref
    check(pos == end, 'extra destruction data')
    return len(bases)


def read_activation_index(data):
    # The runtime checks the CRC against the actual ACTI, WATR and IDLE
    # records in OBIDX. Here check the complete framing and condition rows.
    check(20 <= len(data) <= 1024 * 1024 and data[:8] == b'OBACT01\0', 'invalid activation header')
    bases, idles = struct.unpack_from('<II', data, 8)
    end = len(data) - 4
    pos = 16 + bases * 8
    check(pos + idles * 8 <= end, 'invalid activation counts')
    previous = 0
    for base, _ in struct.iter_unpack('<II', data[16:pos]):
        check(base > previous, 'invalid activation base')
        previous = base
    previous = 0
    for _ in range(idles):
        check(pos + 8 <= end, 'truncated activation idle')
        idle, count = struct.unpack_from('<II', data, pos)
        pos += 8
        check(idle > previous and count <= 128 and pos + count * 23 <= end, 'invalid activation idle')
        previous = idle
        for i in range(count):
            op, value, func, _, _, run_on, ref = struct.unpack_from('<BfH4I', data, pos)
            valid_value = struct.unpack_from('<I', data, pos + 1)[0] != 0 if op & 4 else math.isfinite(value)
            check(op >> 5 <= 5 and func != 0 and valid_value and run_on <= 4
                  and (run_on != 2 or ref != 0) and (i + 1 < count or not op & 1),
                  'invalid activation condition')
            pos += 23
    check(pos == end, 'extra activation data')
    return bases


def campaign_tables(root):
    readers = {'door_bases.bin': read_door_index, 'patrol.bin': read_patrol_index,
               'destruction.bin': read_destruction_index,
               'package_dialogue.bin': lambda data: read_dialogue_table(data, True),
               'shared_infos.bin': lambda data: read_dialogue_table(data, False)}
    # Optional companions in existing v35 installations contribute a
    # fingerprint when present, independently of the mandatory tables.
    areas = root / 'dialogue_areas.bin'
    if areas.exists():
        check(areas.is_file() and areas.stat().st_size <= 20 + 16 * DIALOGUE_AREA_LIMIT,
              'invalid dialogue areas file')
        readers[areas.name] = read_dialogue_areas
    activation = root / 'activation.bin'
    if activation.exists():
        check(activation.is_file() and activation.stat().st_size <= 1024 * 1024, 'invalid activation file')
        readers[activation.name] = read_activation_index
    return {name: reader((root / name).read_bytes()) if (root / name).is_file() else None
            for name, reader in readers.items()}


def read_global_index(data):
    magic, version, count = struct.unpack_from('<8sII', data)
    check(magic == b'OBACM01\0' and version == 1, 'unknown actor index')
    offset = 16
    keys = []
    for _ in range(count):
        size, = struct.unpack_from('<H', data, offset)
        offset += 2
        keys.append(data[offset:offset + size].decode('utf-8'))
        offset += size
    rows, = struct.unpack_from('<I', data, offset)
    check(len(data) == offset + 4 + 12 * rows, 'actor index length mismatch')
    index = collections.defaultdict(set)
    for ref, base, key in struct.iter_unpack('<III', data[offset + 4:]):
        check(key < len(keys), 'unknown cell key')
        index[keys[key]].add((ref, base))
    check(sum(map(len, index.values())) == rows, 'duplicate actor row')
    return index


def inflate(blob, expected, raw=False):
    check(0 < expected <= 256 * 1024 * 1024, 'oversized or empty stream')
    z = zlib.decompressobj(-15 if raw else 15)
    result = z.decompress(blob, expected + 1)
    check(z.eof and not z.unused_data and len(result) == expected, 'corrupt deflate stream')
    return result


def validate_cell(blob, version, expected):
    magic, size = struct.unpack_from('<4sI', blob)
    check(magic == b'OBC9', 'missing zlib envelope')
    stream_end = len(blob)
    indexed = blob.endswith(b'OBSEEK1\0')
    check(version < 33 or not expected or indexed, 'missing actor seek directory')
    if indexed:
        crc, count = struct.unpack_from('<II', blob, len(blob) - 16)
        stream_end -= 16 + count * 32
        check(0 < count <= 4096 and stream_end > 8, 'invalid actor directory size')
        table = blob[stream_end:-16]
        check(zlib.crc32(table) == crc, 'directory checksum mismatch')
        actors = set()
        previous_end = 8
        for ref, base, _, flags, offset, length, raw_len, checksum in struct.iter_unpack('<8I', table):
            end = offset + length
            check(flags < 4 and previous_end <= offset < end <= stream_end and raw_len <= 32 * 1024**2,
                  'invalid actor block bounds')
            block = inflate(blob[offset:end] + b'\x03\x00', raw_len, raw=True)
            check(zlib.crc32(block) == checksum, 'actor checksum mismatch')
            check(struct.unpack_from('<II', block) == (ref, base), 'actor identity mismatch')
            actors.add((ref, base))
            previous_end = end
        check(actors == expected, 'actor directory differs from global index')
    raw = inflate(blob[8:stream_end], size)
    check(struct.unpack_from('<8sI', raw) == (b'OBCEL01\0', version), 'inconsistent cell version')
    return indexed


def archive_headers(root, manifest):
    """Reject a partial sync or stale archive from another pack generation."""
    version = manifest['version']
    declarations = (
        ('index.obidx', b'OBIDX01\0', 'index_bytes', None),
        ('anims.obanim', b'OBANM01\0', 'anims_bytes', 'anim_count'),
        ('textures*.obtex', b'OBTEX01\0', 'textures_bytes', 'texture_count'),
        ('meshes.obmsh', b'OBMSH01\0', 'meshes_bytes', 'mesh_count'),
        ('statics*.obstm', b'OBSTM01\0', 'statics_bytes', 'static_mesh_count'),
        ('world_lod.oblod', b'OBLOD01\0', 'lod_bytes', 'lod_tile_count'),
        ('voices*.obvox', b'OBVOX01\0', 'voices_bytes', 'voice_count'),
        ('voices*.oblip', b'OBLIP01\0', 'lips_bytes', 'lip_count'),
        ('sfx*.obvox', b'OBVOX01\0', None, None),
        ('fp_nifs.obfp', b'OBFP01\0\0', None, None),
    )
    counts = {}
    for pattern, expected, size_key, count_key in declarations:
        size = count = 0
        for archive in sorted(root.glob(pattern)):
            with archive.open('rb') as f:
                header = f.read(16)
            check(len(header) == 16, f'{archive.name} missing archive header')
            magic, schema, entries = struct.unpack('<8sII', header)
            check(magic == expected and version == schema, f'{archive.name} archive type or version mismatch')
            size += archive.stat().st_size
            count += entries
        if size_key:
            check(size == manifest.get(size_key, 0), f'{pattern} size mismatch')
        if count_key:
            check(count == manifest.get(count_key, 0), f'{pattern} entry count mismatch')
        if pattern != 'index.obidx':
            counts[pattern.replace('*', '')] = count
    return counts


def inspect(data):
    root = Path(data) / '.openbryo'
    manifest = json.loads((root / 'pack.json').read_bytes())
    version = manifest['version']
    index_file = root / 'index.obidx'
    check(index_file.stat().st_size == manifest['index_bytes'], 'index size mismatch')
    with index_file.open('rb') as stream:
        check(stream.read(12) == struct.pack('<8sI', b'OBIDX01\0', version), 'index schema mismatch')
    tables = campaign_tables(root)
    counts = archive_headers(root, manifest)
    index = read_global_index((root / 'actor_cells.bin').read_bytes())
    seen = set()
    directories = 0
    for cell in manifest['cells']:
        key = cell['key']
        check(key and '/' not in key and '\\' not in key and key not in seen, 'invalid or duplicate cell key')
        seen.add(key)
        path = root / 'cells' / (key + '.obcell')
        try:
            check(path.stat().st_size == cell['byte_len'], 'cell size mismatch')
            directories += int(validate_cell(path.read_bytes(), version, index.get(key, set())))
        except (ValueError, zlib.error, struct.error) as exc:
            raise ValueError(f'{key}: {exc}') from exc
    check(index.keys() <= seen and seen and index, 'orphaned or missing actor entries')
    return {'version': version, 'cells': len(seen), 'worlds': len(manifest['worlds']),
            'actor_cells': len(index), 'placements': sum(map(len, index.values())),
            'seek_directories': directories, 'door_bases': tables['door_bases.bin'],
            'campaign_tables': tables, 'archives': counts}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('data', type=Path)
    print(json.dumps(inspect(parser.parse_args().data), sort_keys=True))
