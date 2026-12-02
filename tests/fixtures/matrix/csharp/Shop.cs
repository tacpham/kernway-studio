// The language matrix's C# program (tests/language_matrix.rs): every C#
// concept the debugger must show, declared before the STOP line; what each
// must look like is concepts.json next to this file.
using System;
using System.Collections.Generic;

record Order(int Id, string Customer);

enum Status { New, Paid }

struct Point
{
    public int X;
    public int Y;
}

class Address
{
    public string City = "Hanoi";
    public int Zip = 10000;
}

static class Shop
{
    static int Total(List<int> items)
    {
        int sum = 0; // INTO
        for (int i = 0; i < items.Count; i++)
        {
            sum += items[i]; // LOOP
        }
        return sum;
    }

    static void Main()
    {
        int count = 3;
        decimal amount = 19.99m;
        double ratio = 0.25;
        char grade = 'A';
        bool vip = true;
        string name = "VIP-7";
        string none = null;
        int[] nums = { 4, 5, 6 };
        var items = new List<int> { 10, 20, 30 };
        var prices = new Dictionary<string, int> { ["tea"] = 4 };
        var roles = new HashSet<string> { "admin", "dev" };
        var order = new Order(7, "ann");
        var orders = new List<Order> { order, new Order(8, "bob") };
        var status = Status.Paid;
        var point = new Point { X = 1, Y = 2 };
        int? maybe = 5;
        int? missing = null;
        var pair = (Name: "tea", Qty: 4);
        var day = new DateTime(2026, 12, 1);
        var anon = new { Sku = "B", Qty = 3 };
        Func<int, int> square = x => x * x;
        var home = new Address();
        Console.WriteLine("start"); // STOP
        int t = Total(items); // CALL
        Console.WriteLine($"{name} {t} {count} {amount} {ratio} {grade} {vip} {none} {nums.Length} {prices.Count} {roles.Count} {order} {orders.Count} {status} {point.X} {maybe} {missing} {pair} {day} {anon} {square(2)} {home.City}"); // AFTER
    }
}
