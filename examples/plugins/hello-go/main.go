// Hello Go: a SOCode native plugin written with the Go SDK (sdk/go). It does
// what hello-native does in Python: a command, a counter in its storage, a
// status item and a notification.
package main

import (
	"context"
	"encoding/json"
	"fmt"
	"os"

	socode "socode-plugin-go"
)

func main() {
	fmt.Fprintln(os.Stderr, "Hello Go started")
	socode.Run(func(h *socode.Host) error {
		h.Command("say-hi", func(ctx context.Context, _ json.RawMessage, c socode.CommandContext) (string, error) {
			return sayHi(ctx, h, c)
		})
		return nil
	})
}

func sayHi(ctx context.Context, h *socode.Host, c socode.CommandContext) (string, error) {
	var count int
	if _, err := h.Storage.Get(ctx, "count", &count); err != nil {
		return "", err
	}
	count++
	if err := h.Storage.Set(ctx, "count", count); err != nil {
		return "", err
	}
	if err := h.StatusItem.Update(ctx, socode.StatusItemUpdate{
		ID:   "count",
		Text: fmt.Sprintf("Hello (%d)", count),
	}); err != nil {
		return "", err
	}
	project := c.Project
	if project == "" {
		project = "no project"
	}
	if _, err := h.Notifications.Show(ctx, socode.Notification{
		Title: "Hi!",
		Body:  fmt.Sprintf("Said hi %d times, in %s.", count, project),
	}); err != nil {
		return "", err
	}
	h.Logf(socode.LogInfo, "said hi (%d)", count)
	return fmt.Sprintf("Hello from a Go plugin (%d)", count), nil
}
