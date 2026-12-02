package com.acme.shop.common;

import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.web.client.RestClient;

/** The HTTP client every service uses: propagates the trace to the callee. */
@Configuration
public class Http {
    @Bean
    public RestClient restClient() {
        return RestClient.builder()
                .requestInterceptor((request, body, execution) -> {
                    request.getHeaders().set("traceparent", Trace.child());
                    return execution.execute(request, body);
                })
                .build();
    }
}
