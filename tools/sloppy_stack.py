#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""The picker's deepest stack, from its code: each function's frame (registers pushed, then `sp += -N` before its first
other instruction) and its direct calls (`call`, and `goto` into another function: a tail call, counted as a call),
the deepest path from a root. Indirect calls (`call rN`) aren't followed: they're listed, with their callers.

    sloppy_stack.py LLVM_OBJDUMP ELF [ROOT ...]     (default root: app_start)"""
import re
import subprocess
import sys
from functools import lru_cache

objdump, elf = sys.argv[1:3]
roots = sys.argv[3:] or ['app_start']
dis = subprocess.run([objdump, '-d', '-C', '--no-show-raw-insn', elf], capture_output=True, text=True, check=True).stdout
head = re.compile(r'^([0-9a-f]+) <(.*)>:$')
call = re.compile(r'\b(call|goto) -?\d+ <(.*?)(\+0x[0-9a-f]+)?>$')
frame, calls, indirect = {}, {}, {}
name = None
for line in dis.splitlines():
    m = head.match(line)
    if m:
        name = m.group(2)
        frame[name], calls[name], indirect[name] = 0, set(), 0
        prologue = True
        continue
    if name is None or ':' not in line:
        continue
    ins = line.split(':', 1)[1].strip()
    if prologue:
        p = re.match(r'\[--sp\] = \{?([^}]*)\}?$', ins)
        s = re.match(r'sp \+= -(\d+)$', ins)
        if p:
            n = 0
            for part in p.group(1).split(','):
                part = part.strip()
                r = re.match(r'r(\d+)-r(\d+)$', part)
                n += abs(int(r.group(1)) - int(r.group(2))) + 1 if r else 1
            frame[name] += 4 * n
            continue
        if s:
            frame[name] += int(s.group(1))
            continue
        prologue = False
    c = call.search(ins)
    if c and c.group(2) != name and (c.group(1) == 'call' or c.group(3) is None):
        calls[name].add(c.group(2))
    elif re.match(r'call r\d+$', ins):
        indirect[name] += 1


@lru_cache(None)
def deepest(f, seen=frozenset()):
    best, path = 0, []
    for g in calls.get(f, ()):
        if g in seen or g not in frame:
            continue
        d, p = deepest(g, seen | {f})
        if d > best:
            best, path = d, p
    return frame.get(f, 0) + best, [f] + path


sys.setrecursionlimit(10000)
for r in roots:
    d, path = deepest(r)
    print(f'{r}: {d} B at most (direct calls)')
    for f in path:
        print(f'  {frame[f]:6d}  {f}' + (f'  ({indirect[f]} indirect)' if indirect[f] else ''))
print('indirect calls in:', ', '.join(f'{f} ({n})' for f, n in indirect.items() if n))


def entry_depth(target, root='app_start'):
    """The most stack in use when target is entered, over the direct-call paths from root, and that path."""
    best = {}

    def walk(f, depth, path, seen):
        if f == target:
            if depth > best.get('d', -1):
                best['d'], best['p'] = depth, path
            return
        for g in calls.get(f, ()):
            if g not in seen and g in frame:
                walk(g, depth + frame[f], path + [g], seen | {g})
    walk(root, 0, [root], {root})
    return best.get('d'), best.get('p')


import os
for t in os.environ.get('ENTRY', '').split(';'):
    if t:
        d, p = entry_depth(t)
        print(f'entering {t}: {d} B', ' > '.join(x.split('::')[-1] for x in (p or [])))
