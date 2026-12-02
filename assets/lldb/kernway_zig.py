# kernway's LLDB formatters for Zig: values read as Zig writes them.
#
# LLDB knows Zig's types only as C structs: a string is `{ptr, len}`, an
# optional is the same struct (null when `ptr` is 0, or a `some` flag), a
# tagged union is `{payload, tag}` with every field of the payload. Loaded by
# kernway for `"type": "zig"` configurations (src/dap/providers/lldb.rs); the
# rules are in the `zig` category, so other languages are untouched.
import lldb

MAX_SHOWN = 200


def _child(v, name):
    c = v.GetChildMemberWithName(name)
    return c if c.IsValid() else None


def _slice_parts(v):
    v = v.GetNonSyntheticValue()
    ptr, n = _child(v, "ptr"), _child(v, "len")
    if ptr is None or n is None:
        return None
    return ptr, n.GetValueAsUnsigned(0)


def _quote(b):
    s = b.decode("utf-8", "replace")
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n") + '"'


def string_summary(valobj, _dict):
    """`[]const u8` / `[]u8`: the text, quoted."""
    parts = _slice_parts(valobj)
    if parts is None:
        return None
    ptr, n = parts
    if ptr.GetValueAsUnsigned(0) == 0:
        return "null" if valobj.GetTypeName().startswith("?") else '""'
    err = lldb.SBError()
    data = valobj.GetProcess().ReadMemory(ptr.GetValueAsUnsigned(0), min(n, 4096), err)
    if not err.Success():
        return None
    return _quote(data) + ("…" if n > 4096 else "")


class SliceChildren:
    """`[]T`: its elements `[0]`, `[1]`… (LLDB would show `ptr` and `len`)."""

    def __init__(self, valobj, _dict):
        self.v = valobj
        self.update()

    def update(self):
        parts = _slice_parts(self.v)
        self.ptr, self.n = parts if parts else (None, 0)
        self.elem = self.ptr.GetType().GetPointeeType() if self.ptr is not None else None
        return False

    def num_children(self):
        # Bytes read as text: nothing to open.
        if self.ptr is None or not self.ptr.GetValueAsUnsigned(0) or self.elem.GetName() == "unsigned char":
            return 0
        return min(self.n, MAX_SHOWN)

    def get_child_index(self, name):
        try:
            return int(name.strip("[]"))
        except ValueError:
            return -1

    def get_child_at_index(self, i):
        if self.elem is None or i >= self.num_children():
            return None
        addr = self.ptr.GetValueAsUnsigned(0) + i * self.elem.GetByteSize()
        return self.v.CreateValueFromAddress("[%d]" % i, addr, self.elem)

    def has_children(self):
        return True


def _is_bytes(valobj):
    parts = _slice_parts(valobj)
    return parts is not None and parts[0].GetType().GetPointeeType().GetName() == "unsigned char"


def any_slice_summary(valobj, _dict):
    """Every slice: text for bytes, the first elements otherwise."""
    if _is_bytes(valobj):
        return string_summary(valobj, _dict)
    return slice_summary(valobj, _dict)


def slice_summary(valobj, _dict):
    parts = _slice_parts(valobj)
    if parts is None:
        return None
    ptr, n = parts
    if ptr.GetValueAsUnsigned(0) == 0 and valobj.GetTypeName().startswith("?"):
        return "null"
    shown = []
    for i in range(min(n, 10)):
        c = valobj.GetChildAtIndex(i)
        shown.append(c.GetSummary() or c.GetValue() or "?")
    more = ", …" if n > 10 else ""
    return "[%s%s]  len = %d" % (", ".join(shown), more, n)


def optional_summary(valobj, _dict):
    """`?T` that is not a slice: `null`, or the value."""
    v = valobj.GetNonSyntheticValue()
    some, data = _child(v, "some"), _child(v, "data")
    if some is not None and data is not None:
        if some.GetValueAsUnsigned(0) == 0:
            return "null"
        return data.GetSummary() or data.GetValue()
    # A pointer-like optional (`?*T`): null is address 0.
    if v.GetType().IsPointerType() and v.GetValueAsUnsigned(0) == 0:
        return "null"
    return None


def is_tagged_union(sbtype, _dict):
    names = sorted(sbtype.GetFieldAtIndex(i).GetName() for i in range(sbtype.GetNumberOfFields()))
    return names == ["payload", "tag"]


def _active(valobj):
    v = valobj.GetNonSyntheticValue()
    tag, payload = _child(v, "tag"), _child(v, "payload")
    if tag is None or payload is None:
        return None, None
    name = tag.GetValue()
    return name, (_child(payload, name) if name else None)


def union_summary(valobj, _dict):
    """`Payment{ .card = "4242" }` → `.card = "4242"`."""
    name, value = _active(valobj)
    if name is None:
        return None
    if value is None:
        return "." + name
    shown = value.GetSummary() or value.GetValue()
    return ".%s = %s" % (name, shown) if shown else "." + name


class UnionChildren:
    """A tagged union opens to its active field only."""

    def __init__(self, valobj, _dict):
        self.v = valobj

    def update(self):
        return False

    def num_children(self):
        return 1 if _active(self.v)[1] is not None else 0

    def get_child_index(self, name):
        return 0 if name == _active(self.v)[0] else -1

    def get_child_at_index(self, i):
        name, value = _active(self.v)
        if i != 0 or value is None:
            return None
        return value.CreateValueFromData(name, value.GetData(), value.GetType())

    def has_children(self):
        return True


def __lldb_init_module(debugger, _dict):
    run = debugger.HandleCommand
    m = __name__
    slices = r"^\\??\\[\\].+$"
    run('type summary add -w zig -F %s.any_slice_summary -x "%s"' % (m, slices))
    run('type synthetic add -w zig -l %s.SliceChildren -x "%s"' % (m, slices))
    run('type summary add -w zig -F %s.optional_summary -x "^\\?[^\\[].*$"' % m)
    run('type summary add -w zig -F %s.union_summary --recognizer-function %s.is_tagged_union' % (m, m))
    run('type synthetic add -w zig -l %s.UnionChildren --recognizer-function %s.is_tagged_union' % (m, m))
    run("type category enable zig")
