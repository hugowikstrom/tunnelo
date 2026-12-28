// tunnelo sätter datorer på samma nät, var de än står.
package main

import (
	"os"

	"tunnelo.nattviken.com/nat/klient"
)

func main() { os.Exit(klient.Kommando(os.Args[1:])) }
