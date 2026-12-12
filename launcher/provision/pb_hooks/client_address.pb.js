// Image-owned client-address hook (D43). Runs only under the platform launcher's provision
// mode, never shipped in or loaded from ./data, and never in a serving worker.
//
// The gateway states the resolved client address of each forwarded request in the
// Remote-Address header; PocketBase's own trusted-proxy setting reads it only when the
// header name is listed there. The platform therefore writes that one setting here, through
// PocketBase's native settings model, so a worker believes exactly the address the gateway
// resolved and nothing else. The setting is not part of the delegated settings interface,
// so no app or host API path can change it; every start of a provisioned database writes it
// again below.
//
// Rightmost rule: should the header ever carry more than the single value the gateway sets,
// the hop nearest the gateway wins, which is the same rule the gateway applies to
// X-Forwarded-For (D28).
onBootstrap((e) => {
    e.next();
    const settings = $app.settings();
    const current = settings.trustedProxy || {};
    const headers = current.headers || [];
    if (headers.length === 1 && headers[0] === "Remote-Address" && current.useLeftmostIP === false) {
        return;
    }
    current.headers = ["Remote-Address"];
    current.useLeftmostIP = false;
    settings.trustedProxy = current;
    $app.save(settings);
});
