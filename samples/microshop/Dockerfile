# One image recipe for every service: docker compose passes MODULE.
# The jar is built on the host (`mvn -DskipTests install`, or kernway's Build).
FROM eclipse-temurin:21-jre
ARG MODULE
COPY ${MODULE}/target/${MODULE}.jar /app/app.jar
ENTRYPOINT ["java", "-jar", "/app/app.jar"]
