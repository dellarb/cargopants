// A small PocketBase Go app with its own migration, route and embedded page.
package main

import (
	"embed"
	"io/fs"
	"log"
	"net/http"
	"os"

	"ganigeorgiev.com/pocketbase/pocketbase"
	"ganigeorgiev.com/pocketbase/pocketbase/apis"
	"ganigeorgiev.com/pocketbase/pocketbase/core"
	"ganigeorgiev.com/pocketbase/pocketbase/plugins/migratecmd"

	_ "example.com/notes/migrations"
)

//go:embed web
var web embed.FS

func main() {
	app := pocketbase.New()

	app.OnServe().BindFunc(func(e *core.ServeEvent) error {
		if err := firstAdmin(e.App); err != nil {
			return err
		}
		e.Router.GET("/api/notes-count", func(re *core.RequestEvent) error {
			n, err := re.App.CountRecords("notes")
			if err != nil {
				return err
			}
			return re.JSON(http.StatusOK, map[string]int64{"count": n})
		})
		files, err := fs.Sub(web, "web")
		if err != nil {
			return err
		}
		e.Router.GET("/{path...}", apis.Static(files, true))
		return e.Next()
	})

	registerRuntime(app, migratecmd.Config{})

	if err := app.Start(); err != nil {
		log.Fatal(err)
	}
}

// firstAdmin is app-managed initial administrator setup. It acts only while the
// app has no users and both variables are set, so it is safe to retry, can be
// configured after the first deploy, and does nothing once an account exists.
// Delete the two variables after the first sign-in.
func firstAdmin(app core.App) error {
	email, password := os.Getenv("ADMIN_EMAIL"), os.Getenv("ADMIN_PASSWORD")
	if email == "" || password == "" {
		return nil
	}
	n, err := app.CountRecords("users")
	if err != nil || n > 0 {
		return err
	}
	users, err := app.FindCollectionByNameOrId("users")
	if err != nil {
		return err
	}
	admin := core.NewRecord(users)
	admin.SetEmail(email)
	admin.SetPassword(password)
	admin.SetVerified(true)
	admin.Set("role", "admin")
	return app.Save(admin)
}
