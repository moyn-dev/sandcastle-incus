package cli

import (
	"fmt"
	"net/http"
	"net/url"
	"strings"

	"github.com/spf13/cobra"
	"rsc.io/qr"
)

// kitchenPairing is the Kitchen's answer to `sc box pair`. The links carry
// the pairing token: they go to stdout and nowhere else.
type kitchenPairing struct {
	PairingURL  string `json:"pairing_url"`
	AppLink     string `json:"app_link"`
	MinutesLeft int    `json:"minutes_left"`
}

func newBoxPairCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var showQR bool
	cmd := &cobra.Command{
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
			if showQR {
				code, err := terminalQR(pairing.PairingURL)
				if err != nil {
					return err
				}
				text += "\n\n" + code + "Scan with your iPhone (it must be on the tailnet)"
			}
			return writeKitchenAnswer(config, opts, text, pairing)
		},
	}
	cmd.Flags().BoolVar(&showQR, "qr", false, "Also print the browser link as a QR code to scan with a phone")
	return cmd
}

const qrQuietZone = 4

// terminalQR draws text as a QR code, two modules per character cell with the
// upper half block: the foreground is the top module, the background the bottom
// one. Explicit black and white keep the polarity on dark and light terminals.
func terminalQR(text string) (string, error) {
	code, err := qr.Encode(text, qr.M)
	if err != nil {
		return "", err
	}
	colour := func(x, y, black, white int) int {
		if code.Black(x, y) {
			return black
		}
		return white
	}
	var b strings.Builder
	for y := -qrQuietZone; y < code.Size+qrQuietZone; y += 2 {
		for x := -qrQuietZone; x < code.Size+qrQuietZone; x++ {
			fmt.Fprintf(&b, "\x1b[%d;%dm▀", colour(x, y, 30, 97), colour(x, y+1, 40, 107))
		}
		b.WriteString("\x1b[0m\n")
	}
	return b.String(), nil
}
