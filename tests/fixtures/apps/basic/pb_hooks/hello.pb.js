routerAdd("GET", "/api/pb1/hello", (e) => {
    return e.json(200, {message:"native PocketBase hook"});
});
