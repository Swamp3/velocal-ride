"""Writes grid.osm.pbf from crates/core/testdata/overpass-grid.json: the same hand-made
roads as an OpenStreetMap extract. Standard library only. Way ids after the file names
keep only those ways and their nodes, as a neighbouring region's extract would.

    cd crates/store/testdata
    python3 -I grid-pbf.py ../../core/testdata/overpass-grid.json grid.osm.pbf
    python3 -I grid-pbf.py ../../core/testdata/overpass-grid.json grid-south.osm.pbf \
        100 110 101 102 106 108 113
    python3 -I grid-pbf.py ../../core/testdata/overpass-grid.json grid-north.osm.pbf \
        108 109 103 104 105 107 111 112
"""

import json
import struct
import sys
import zlib


def varint(n):
    out = bytearray()
    while True:
        byte, n = n & 0x7F, n >> 7
        out.append(byte | (0x80 if n else 0))
        if not n:
            return bytes(out)


def zigzag(n):
    return (n << 1) ^ (n >> 63)


def field(number, wire, payload):
    key = varint(number << 3 | wire)
    if wire == 0:
        return key + varint(payload)
    return key + varint(len(payload)) + payload


def packed(number, values, signed=False):
    return field(number, 2, b"".join(varint(zigzag(v) if signed else v) for v in values))


def deltas(values):
    return [b - a for a, b in zip([0] + values, values)]


def blob(kind, data):
    body = field(2, 0, len(data)) + field(3, 2, zlib.compress(data))
    header = field(1, 2, kind.encode()) + field(3, 0, len(body))
    return struct.pack(">I", len(header)) + header + body


def main(source, target, keep):
    elements = json.load(open(source))["elements"]
    ways = sorted((e for e in elements if e["type"] == "way"), key=lambda e: e["id"])
    nodes = sorted((e for e in elements if e["type"] == "node"), key=lambda e: e["id"])
    if keep:
        ways = [w for w in ways if w["id"] in keep]
        used = {n for w in ways for n in w["nodes"]}
        nodes = [n for n in nodes if n["id"] in used]
    strings = [""]

    def index(s):
        if s not in strings:
            strings.append(s)
        return strings.index(s)

    dense = (
        packed(1, deltas([n["id"] for n in nodes]), True)
        + packed(8, deltas([round(n["lat"] * 1e7) for n in nodes]), True)
        + packed(9, deltas([round(n["lon"] * 1e7) for n in nodes]), True)
    )
    group_ways = b""
    for way in ways:
        tags = sorted(way.get("tags", {}).items())
        group_ways += field(3, 2, field(1, 0, way["id"])
                            + packed(2, [index(k) for k, _ in tags])
                            + packed(3, [index(v) for _, v in tags])
                            + packed(8, deltas(way["nodes"]), True))
    table = b"".join(field(1, 2, s.encode()) for s in strings)
    block = field(1, 2, table) + field(2, 2, field(2, 2, dense)) + field(2, 2, group_ways)
    header = (field(4, 2, b"OsmSchema-V0.6") + field(4, 2, b"DenseNodes")
              + field(16, 2, b"grid-pbf.py") + field(32, 0, 1765497600))
    with open(target, "wb") as out:
        out.write(blob("OSMHeader", header) + blob("OSMData", block))


main(sys.argv[1], sys.argv[2], {int(a) for a in sys.argv[3:]})
