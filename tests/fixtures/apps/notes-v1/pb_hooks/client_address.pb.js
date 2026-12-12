routerAdd("GET", "/api/test/client-address", (e) => {
    return e.json(200, { real: String(e.realIP()), remote: String(e.remoteIP()) });
});
