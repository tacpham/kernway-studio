// The language matrix's Zig program (tests/language_matrix.rs): every Zig
// concept the debugger must show, declared before the STOP line; what each
// must look like is concepts.json next to this file. `_ = &x;` keeps a value
// in memory (Zig would fold a constant away, leaving nothing to look at).
const std = @import("std");

const Order = struct { id: u32, customer: []const u8 };
const Status = enum { new, paid };
const Payment = union(enum) { card: []const u8, cash: void };

fn total(items: []const i32) i32 {
    var sum: i32 = 0; // INTO
    var i: usize = 0;
    while (i < items.len) : (i += 1) {
        sum += items[i]; // LOOP
    }
    return sum;
}

pub fn main() void {
    var count: i32 = 3;
    _ = &count;
    var price: f64 = 12.5;
    _ = &price;
    var vip = true;
    _ = &vip;
    var name: []const u8 = "VIP-7";
    _ = &name;
    var nickname: ?[]const u8 = null;
    _ = &nickname;
    var coupon: ?[]const u8 = "TET";
    _ = &coupon;
    var items = [_]i32{ 10, 20, 30 };
    _ = &items;
    var order = Order{ .id = 7, .customer = "ann" };
    _ = &order;
    var status = Status.paid;
    _ = &status;
    var payment = Payment{ .card = "4242" };
    _ = &payment;
    std.debug.print("start\n", .{}); // STOP
    const t = total(&items); // CALL
    std.debug.print("{s} {d} {d} {d} {} {?s} {?s} {d} {s} {} {}\n", .{ name, t, count, price, vip, nickname, coupon, order.id, order.customer, status, payment }); // AFTER
}
