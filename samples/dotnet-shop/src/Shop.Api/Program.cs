// A small ASP.NET Core API to debug with kernway:
//   POST /orders  {"customerId": 7, "lines": [{"sku": "KB-01", "qty": 1}]}
//   GET  /orders/{id}
using Shop.Core;

var builder = WebApplication.CreateBuilder(args);
// One line per log entry, with a timestamp (kernway shows it in local time).
builder.Logging.AddSimpleConsole(o =>
{
    o.SingleLine = true;
    o.TimestampFormat = "yyyy-MM-ddTHH:mm:ss.fffK ";
});
var app = builder.Build();
var orders = new Dictionary<int, Quote>();
var nextId = 1000;

app.MapPost("/orders", (PlaceOrder req, ILogger<Program> log) =>
{
    log.LogInformation("Placing order for customer {Customer} ({Lines} lines)", req.CustomerId, req.Lines.Count);
    var quote = Pricing.Price(req.CustomerId, req.Lines);
    var id = Interlocked.Increment(ref nextId);
    orders[id] = quote;
    log.LogInformation("Order {Id}: {Tier} customer pays {Total} (subtotal {Subtotal})", id, quote.Tier, quote.Total, quote.Subtotal);
    return Results.Ok(new { id, quote.Tier, quote.Subtotal, quote.Total });
});

app.MapGet("/orders/{id:int}", (int id) => orders.TryGetValue(id, out var q) ? Results.Ok(q) : Results.NotFound());

app.Run();

record PlaceOrder(int CustomerId, List<OrderLine> Lines);
