package com.acme.shop.common;

import jakarta.servlet.FilterChain;
import jakarta.servlet.ServletException;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;
import org.slf4j.MDC;
import org.springframework.stereotype.Component;
import org.springframework.web.filter.OncePerRequestFilter;

import java.io.IOException;
import java.security.SecureRandom;
import java.util.HexFormat;

/**
 * W3C Trace Context, minimal: every incoming request gets a {@code traceparent}
 * (kept from the caller or created), stored for outgoing calls and the log MDC.
 * One user request can then be followed across all services.
 */
@Component
public class Trace extends OncePerRequestFilter {
    private static final ThreadLocal<String> CURRENT = new ThreadLocal<>();
    private static final SecureRandom RANDOM = new SecureRandom();

    public static String current() {
        return CURRENT.get();
    }

    /** traceparent for a call made from this request: same trace id, new span id. */
    public static String child() {
        String tp = CURRENT.get();
        String traceId = tp != null && tp.length() >= 35 ? tp.substring(3, 35) : hex(16);
        return "00-" + traceId + "-" + hex(8) + "-01";
    }

    private static String hex(int bytes) {
        byte[] b = new byte[bytes];
        RANDOM.nextBytes(b);
        return HexFormat.of().formatHex(b);
    }

    @Override
    protected void doFilterInternal(HttpServletRequest req, HttpServletResponse res, FilterChain chain)
            throws ServletException, IOException {
        String tp = req.getHeader("traceparent");
        if (tp == null || tp.length() < 55) {
            tp = "00-" + hex(16) + "-" + hex(8) + "-01";
        }
        CURRENT.set(tp);
        MDC.put("traceId", tp.substring(3, 35));
        res.setHeader("traceparent", tp);
        try {
            chain.doFilter(req, res);
        } finally {
            CURRENT.remove();
            MDC.remove("traceId");
        }
    }
}
