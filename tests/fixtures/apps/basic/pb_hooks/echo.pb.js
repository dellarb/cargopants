// Test-only route: reports what the gateway forwarded, so header hygiene is observable.
routerAdd("GET", "/api/test/echo", (e) => {
    const headers = {};
    for (const name of [
        "x-forwarded-for", "x-forwarded-host", "forwarded", "x-real-ip",
        "x-hop", "keep-alive", "authorization", "x-app",
    ]) {
        const value = e.request.header.get(name);
        if (value) {
            headers[name] = value;
        }
    }
    return e.json(200, { headers: headers, host: e.request.host, uri: e.request.requestURI });
});
routerAdd("POST", "/api/test/size", (e) => {
    return e.json(200, { bytes: readerToString(e.request.body).length });
});
