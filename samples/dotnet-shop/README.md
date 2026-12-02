# dotnet-shop

A two-project .NET solution (ASP.NET Core API + a pricing library) to try
kernway's C# support: open this folder, pick **ASP.NET: Shop.Api** and press F5 —
kernway builds the project, downloads the debugger on first use and starts it.

```sh
curl -X POST localhost:5180/orders -H 'Content-Type: application/json' \
     -d '{"customerId":7,"lines":[{"sku":"KB-01","qty":1}]}'
```

There is a deliberate bug for debugging practice: gold and silver customers
should get 10% / 5% off, but nobody gets a discount. (Spoiler in `Pricing.cs`.)
