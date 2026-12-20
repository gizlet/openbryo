#!/usr/bin/env python3
"""Verify a local full-world pack and all optional actor seek records without loading meshes."""
from __future__ import annotations

import argparse
import collections
import json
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
    doors = root / 'door_bases.bin'
    door_count = read_door_index(doors.read_bytes()) if doors.exists() else None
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
            'seek_directories': directories, 'door_bases': door_count, 'archives': counts}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('data', type=Path)
    print(json.dumps(inspect(parser.parse_args().data), sort_keys=True))
