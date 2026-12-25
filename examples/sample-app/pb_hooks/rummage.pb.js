// The server code: POST /api/rummage pulls something out of the pocket and saves it.
routerAdd("POST", "/api/rummage", (e) => {
    const pocket = [
        "🧾 A receipt from 2019, fully illegible",
        "🔧 An Allen key. Every sofa you own is now suspect",
        "🔩 The one screw that was left over",
        "🪙 Five cents. Drinks are on you",
        "🔑 A key. It opens something, somewhere",
        "🍬 A mint of uncertain age",
        "🧦 A sock. Just the one",
        "🔌 A cable for a phone you no longer own",
        "🖊️ A pen that works. Guard it",
        "🎫 A raffle ticket. You did not win",
        "🧤 The left glove. The right one is at large",
        "🪨 A really good rock",
        "🔋 A battery. Charged? Nobody knows",
        "🍪 Biscuit, formerly",
        "📎 A paper clip with big plans",
        "🦎 A gecko. He lives here now",
        "🗺️ A map of a different pocket",
        "👖 A smaller pair of cargo pants",
        "🛒 A shopping list that just says \"the thing\"",
        "💾 A floppy disk labelled FINAL_v2_REAL",
    ]
    // Nobody finds the same thing twice in a row.
    const [last] = $app.findRecordsByFilter("finds", "id != ''", "-found", 1, 0)
    const rest = pocket.filter((item) => !last || item !== last.getString("item"))

    const find = new Record($app.findCollectionByNameOrId("finds"))
    find.set("item", rest[Math.floor(Math.random() * rest.length)])
    $app.save(find)

    // Even cargo pants have limits: keep the newest 100.
    $app.findRecordsByFilter("finds", "id != ''", "-found", 50, 100).forEach((old) => $app.delete(old))

    return e.json(200, find)
})
