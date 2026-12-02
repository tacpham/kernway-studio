# microshop

A small microservice system used to exercise kernway on something realistic:
a 7-module Maven build, 6 Spring Boot services running in Docker with PostgreSQL
and Kafka, calling each other over HTTP with W3C `traceparent` propagation.

```
client ──► gateway :28080 ──► order-service ──► customer-service
                                    │      ├──► catalog-service   (stock, prices in cents)
                                    │      └──► payment-service   (limits per tier)
                                    └──► Kafka "order-events" ──► notification-service
```

Run (or let kernway do it — Build, then `docker_compose up`, then debug "Docker: all services"):

```sh
mvn -DskipTests install
docker compose up -d --build
curl -X POST localhost:28080/api/orders -H 'Content-Type: application/json' \
     -d '{"customerId":7,"lines":[{"sku":"KB-01","qty":1}]}'
```

Every service listens for a debugger on its 510x port (gateway 5101 … notification 5106).

There is a deliberate bug for debugging practice: orders are declined far below
the customers' spending limits. (Spoiler in `payment-service`.)
