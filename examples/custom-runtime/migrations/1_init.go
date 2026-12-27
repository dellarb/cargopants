// Migrations must run with no app variables set: activation first tries them on
// a disposable empty database.
package migrations

import (
	"ganigeorgiev.com/pocketbase/pocketbase/core"
	m "ganigeorgiev.com/pocketbase/pocketbase/migrations"
)

func init() {
	m.Register(func(app core.App) error {
		users, err := app.FindCollectionByNameOrId("users")
		if err != nil {
			return err
		}
		users.Fields.Add(&core.SelectField{Name: "role", Values: []string{"user", "admin"}, MaxSelect: 1})
		// Nobody can give themselves a role at sign-up or later.
		users.CreateRule = nil
		users.UpdateRule = nil
		if err := app.Save(users); err != nil {
			return err
		}
		notes := core.NewBaseCollection("notes")
		notes.Fields.Add(&core.TextField{Name: "title", Required: true})
		signedIn := "@request.auth.id != \"\""
		notes.ListRule, notes.ViewRule, notes.CreateRule = &signedIn, &signedIn, &signedIn
		return app.Save(notes)
	}, nil)
}
