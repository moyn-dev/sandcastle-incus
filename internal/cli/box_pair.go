package cli

import (
	"fmt"
	"net/http"
	"net/url"

	"github.com/spf13/cobra"
)

// kitchenPairing is the Kitchen's answer to `sc box pair`. The links carry
// the pairing token: they go to stdout and nowhere else.
type kitchenPairing struct {
	PairingURL  string `json:"pairing_url"`
	AppLink     string `json:"app_link"`
	MinutesLeft int    `json:"minutes_left"`
}

func newBoxPairCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "pair <box>",
		Short: "Ask a running Box for a new pairing link",
		Long: "Ask a running Box for a new pairing link for its T3, as the Box's pairing page does.\n" +
			"You need to reach the Box: you launched it, or you can write to its repository.\n" +
			"The link is valid for 15 minutes and holds a secret token: do not share or log it.",
		Args: kitchenNames("Box"),
		RunE: func(cmd *cobra.Command, args []string) error {
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var pairing kitchenPairing
			if _, err := kitchen.waiting(kitchenPairingTimeout).call(cmd.Context(), http.MethodPost, "/api/cli/boxes/"+url.PathEscape(args[0])+"/pairing", nil, &pairing); err != nil {
				return err
			}
			text := fmt.Sprintf("Pairing link for %s, valid for %d more minutes:\n  Browser:      %s\n  T3 app link:  %s",
				args[0], pairing.MinutesLeft, pairing.PairingURL, pairing.AppLink)
			return writeKitchenAnswer(config, opts, text, pairing)
		},
	}
}
