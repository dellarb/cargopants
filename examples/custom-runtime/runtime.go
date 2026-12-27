// Copy this file beside your main.go. It gives an existing PocketBase Go app the
// launch behaviour of stock PocketBase, which a custom release must keep:
// the stock flags, JavaScript hooks and migrations, and the pb_public directory.
//
// Call registerRuntime once, after your own hooks and routes, in place of your
// own jsvm and migratecmd registration.
package main

import (
	"net/http"
	"os"
	"path/filepath"

	"ganigeorgiev.com/pocketbase/pocketbase"
	"ganigeorgiev.com/pocketbase/pocketbase/apis"
	"ganigeorgiev.com/pocketbase/pocketbase/core"
	"ganigeorgiev.com/pocketbase/pocketbase/plugins/jsvm"
	"ganigeorgiev.com/pocketbase/pocketbase/plugins/migratecmd"
	"ganigeorgiev.com/pocketbase/pocketbase/tools/hook"
)

// migrate holds your usual migratecmd settings (the zero value is fine).
// Command line flags override its Dir and Automigrate.
func registerRuntime(app *pocketbase.PocketBase, migrate migratecmd.Config) {
	flags := app.RootCmd.PersistentFlags()
	hooksDir := flags.String("hooksDir", "", "the directory with the JS app hooks")
	hooksWatch := flags.Bool("hooksWatch", false, "restart on pb_hooks changes")
	hooksPool := flags.Int("hooksPool", 15, "prewarmed JS runtimes")
	migrationsDir := flags.String("migrationsDir", migrate.Dir, "the directory with migrations")
	automigrate := flags.Bool("automigrate", migrate.Automigrate, "generate migrations on collection changes")
	publicDir := flags.String("publicDir", filepath.Join(os.Args[0], "../pb_public"), "static files directory")
	indexFallback := flags.Bool("indexFallback", true, "serve index.html for missing static paths")
	app.RootCmd.ParseFlags(os.Args[1:])

	// Required: account setup and scheduled-job discovery run as JS hooks.
	jsvm.MustRegister(app, jsvm.Config{
		HooksDir:      *hooksDir,
		HooksWatch:    *hooksWatch,
		HooksPoolSize: *hooksPool,
		MigrationsDir: *migrationsDir,
	})
	migrate.Dir, migrate.Automigrate = *migrationsDir, *automigrate
	migratecmd.MustRegister(app, app.RootCmd, migrate)

	app.OnServe().Bind(&hook.Handler[*core.ServeEvent]{
		Func: func(e *core.ServeEvent) error {
			// The platform names the app's primary public URL. It fills the app URL
			// only while that still holds PocketBase's default.
			if url := os.Getenv("PUBLIC_URL_PRIMARY"); url != "" && e.App.Settings().Meta.AppURL == "http://localhost:8090" {
				e.App.Settings().Meta.AppURL = url
			}
			// Your own root route wins, e.g. an embedded frontend.
			if !e.Router.HasRoute(http.MethodGet, "/{path...}") {
				e.Router.GET("/{path...}", apis.Static(os.DirFS(*publicDir), *indexFallback))
			}
			return e.Next()
		},
		Priority: 999,
	})
}
