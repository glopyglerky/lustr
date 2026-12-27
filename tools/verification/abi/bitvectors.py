"""Exhaustive interpreter for the closed scalar LLVM fragment in verify.py."""

from functools import reduce
from operator import or_
import re


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


# Lane n is code point n. Delete surrogates, including from every complement.
LIMIT = 0x110000
DOMAIN = ((1 << LIMIT) - 1) ^ (((1 << 0x800) - 1) << 0xD800)
require(DOMAIN.bit_count() == 1_112_064, "wrong scalar domain")


def column(bit):
    """Bit k alternates runs of 2**k zeros and 2**k ones."""
    run = 1 << bit
    if run >= LIMIT:
        return 0
    pattern = ((1 << run) - 1) << run
    period = 2 * run
    while period < LIMIT:
        pattern |= pattern << period
        period *= 2
    return pattern & DOMAIN


# A w-bit value is w bit planes, least significant first. Integer AND,
# OR and XOR operate on all Unicode lanes independently, with no carries.
CHAR = tuple(column(bit) for bit in range(32))
BOOL = "zeroext i1"
RESULT = {"permits": BOOL, "blocks": BOOL, "enabled": BOOL, "decide": BOOL, "choose": "i32", "route": "i32"}
CALLS = {"permits": (), "blocks": (), "enabled": (), "decide": ("enabled",), "choose": ("enabled",),
         "route": ("decide", "choose")}


def specification(active):
    """Independent closed forms over the input lanes, with no IR or calls."""
    x = 1 << ord("x")
    z = ord("z")
    fallback = tuple(DOMAIN if z & (1 << i) else 0 for i in range(32))
    filtered = tuple((c & ~x) | (d & x) for c, d in zip(CHAR, fallback, strict=True))
    return {
        "permits": (DOMAIN ^ x if active else 0,),
        "blocks": (x if active else DOMAIN,),
        "enabled": (DOMAIN ^ x if active else 0,),
        "decide": (DOMAIN if active else x,),
        "choose": filtered if active else fallback,
        "route": fallback if active else filtered,
    }


def literal(width, number):
    n = int(number)
    # The only byte literals are booleans. Every i32 producer is a scalar
    # literal, a char input, a copy or a selection of those. Thus all loads
    # satisfy the allowed !range metadata on every path, including dead arms.
    require((width == 8 and n in (0, 1)) or
            (width == 32 and 0 <= n < LIMIT and not 0xD800 <= n < 0xE000),
            "literal outside the modeled Rust type")
    return tuple(DOMAIN if n & (1 << i) else 0 for i in range(width))


def difference(a, b):
    return reduce(or_, (x ^ y for x, y in zip(a, b, strict=True)), 0)


def parse(name, ir, native, rust):
    """One complete, already llvm-as checked module. No implicit externs."""
    require(re.fullmatch(r"[ -~\n\t]+", ir), "unexpected character in LLVM assembly")
    lines = [s.strip(" \t") for s in ir.split("\n")]
    lines = [s for s in lines if s and not s.startswith(";")]
    require(lines.pop(0) == 'source_filename = "lust.c"', "unexpected module")
    # Imported calls use the Rust export name. Local calls use the native name.
    symbols = rust if name == "route" else native
    callees = {symbols[f]: f for f in CALLS[name]}
    expected = {f"declare {RESULT[f]} @{sym}(i1 zeroext, i32)" for sym, f in callees.items()}
    inert = {"declare i32 @__gcc_personality_v0(...)",
             "declare void @llvm.lifetime.start.p0(i64, ptr)",
             "declare void @llvm.lifetime.end.p0(i64, ptr)"}
    while lines[0].startswith("declare "):
        decl = lines.pop(0)
        if decl not in inert:
            require(decl in expected, f"unexpected declaration {decl}")
            expected.remove(decl)
    header = (f"define {RESULT[name]} @{native[name]}"
              "(i1 zeroext noundef %incoming1, i32 noundef %p2) nounwind {")
    require(not expected and lines.pop(0) == header and lines.pop() == "}", f"{name} ABI")
    blocks = {}
    for line in lines:
        if re.fullmatch(r"(entry|bb[0-9]+):", line):
            label = line[:-1]
            require(label not in blocks and (blocks or label == "entry"), "invalid block")
            blocks[label] = []
        else:
            require(blocks, "missing block label")
            blocks[label].append(line)
    return blocks, callees


def execute(program, name, active, ch):
    """Evaluate both successors with separate stack frames, then merge by lane."""
    blocks, callees = program[name]
    visited, called = set(), set()

    def visit(label, registers, slots, path):
        require(label not in path, "loop outside the proof fragment")
        visited.add(label)
        path = path | {label}

        def value(operand, width):
            v = registers[operand] if operand.startswith("%") else literal(width, operand)
            require(len(v) == width, "value width mismatch")
            return v

        def memory(width, ptr, align):
            size = int(width)
            require(slots[ptr][0] == size and (align is None or int(align) == size // 8),
                    "access outside a naturally aligned scalar slot")
            return size

        def evaluate(expr):
            if m := re.fullmatch(r"zext i1 (%\w+) to i8", expr):
                return value(m[1], 1) + (0,) * 7
            if m := re.fullmatch(r"trunc i8 (%\w+|[0-9]+) to i1", expr):
                return value(m[1], 8)[:1]
            if m := re.fullmatch(r"xor i8 (%\w+), ([01])", expr):
                return tuple(x ^ y for x, y in zip(value(m[1], 8), literal(8, m[2]), strict=True))
            if m := re.fullmatch(r"icmp (eq|ne) i(8|32) (%\w+), ([0-9]+)", expr):
                size = int(m[2])
                different = difference(value(m[3], size), literal(size, m[4]))
                return (different if m[1] == "ne" else DOMAIN ^ different,)
            if m := re.fullmatch(r"load i(8|32), ptr (%\w+)(?:, align ([0-9]+))?(.*)", expr):
                size = memory(m[1], m[2], m[3])
                upper = 2 if size == 8 else LIMIT
                metadata = f", !range !{{i{size} 0, i{size} {upper}}}, !noundef !{{}}"
                require(m[4] in ("", metadata), "unmodeled load metadata")
                result = slots[m[2]][1]
                require(result is not None, "uninitialized load")
                return result
            if m := re.fullmatch(r"call (zeroext i1|i32) @(\w+)\(i1 zeroext (%\w+), i32 (%\w+)\)", expr):
                callee = callees[m[2]]
                require(m[1] == RESULT[callee], "ABI mismatch at call")
                called.add(callee)
                return execute(program, callee, value(m[3], 1), value(m[4], 32))
            raise ValueError(f"unsupported expression {expr}")

        *body, end = blocks[label]
        for line in body:
            if m := re.fullmatch(r"(%\w+) = alloca i(8|32), align ([0-9]+)", line):
                require(int(m[2]) == int(m[3]) * 8, "misaligned alloca")
                slots[m[1]] = (int(m[2]), None)
            elif m := re.fullmatch(r"store i(8|32) (%\w+|[0-9]+), ptr (%\w+)(?:, align ([0-9]+))?", line):
                size = memory(m[1], m[3], m[4])
                slots[m[3]] = (size, value(m[2], size))
            elif m := re.fullmatch(r"(%\w+) = (.+)", line):
                registers[m[1]] = evaluate(m[2])
            else:
                raise ValueError(f"unsupported instruction {line}")
        if m := re.fullmatch(r"br label %(bb[0-9]+)", end):
            return visit(m[1], registers, slots, path)
        if m := re.fullmatch(r"br i1 (%\w+), label %(bb[0-9]+), label %(bb[0-9]+)", end):
            mask, = value(m[1], 1)
            yes = visit(m[2], registers.copy(), slots.copy(), path)
            no = visit(m[3], registers, slots, path)
            return tuple((a & mask) | (b & ~mask) for a, b in zip(yes, no, strict=True))
        if m := re.fullmatch(r"ret i(1|32) (%\w+)", end):
            require(int(m[1]) == (1 if RESULT[name] == BOOL else 32), "return ABI")
            return value(m[2], int(m[1]))
        raise ValueError(f"unsupported terminator {end}")

    result = visit("entry", {"%incoming1": active, "%p2": ch}, {}, set())
    require(visited == blocks.keys() and called == set(CALLS[name]), f"{name} coverage")
    return result


class Counterexample(ValueError):
    pass


def prove(modules, native, rust):
    require(modules.keys() == RESULT.keys(), "incomplete program")
    program = {f: parse(f, modules[f], native, rust) for f in RESULT}
    checked = {name: 0 for name in RESULT}
    for active in (False, True):
        expected_results = specification(active)
        require(expected_results.keys() == RESULT.keys(), "incomplete specification")
        for name, expected in expected_results.items():
            actual = execute(program, name, (DOMAIN if active else 0,), CHAR)
            mismatch = difference(actual, expected)
            if mismatch:
                lane = (mismatch & -mismatch).bit_length() - 1

                def at(v):
                    return sum(((bits >> lane) & 1) << i for i, bits in enumerate(v))

                raise Counterexample(f"{name}({active}, U+{lane:04X}) returned {at(actual)}, "
                                     f"expected {at(expected)}")
            checked[name] += DOMAIN.bit_count()
    require(all(count == 2_224_128 for count in checked.values()), "incomplete input coverage")
    return checked
