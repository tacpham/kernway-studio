package com.acme.web;

import jakarta.servlet.annotation.WebServlet;
import jakarta.servlet.http.HttpServlet;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;
import java.io.IOException;

/** Test servlet for tests/java_servers.rs — line numbers are referenced there. */
@WebServlet(urlPatterns = "/hello", loadOnStartup = 1)
public class HelloServlet extends HttpServlet {
    private int calls;

    @Override
    public void init() {
        calls = 0; // line 16: runs while the server deploys the app (startup)
    }

    @Override
    protected void doGet(HttpServletRequest req, HttpServletResponse resp) throws IOException {
        String name = req.getParameter("name");
        calls++;
        String greeting = "Hello " + name + " #" + calls; // line 23: conditional breakpoint
        resp.setContentType("text/plain"); // line 24: logpoint
        resp.getWriter().println(greeting);
    }
}
