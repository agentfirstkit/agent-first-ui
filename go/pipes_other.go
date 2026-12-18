//go:build !darwin && !linux && !freebsd && !netbsd && !openbsd && !dragonfly

package afui

import (
	"errors"
	"os"
)

func openPipes() (*os.File, *os.File, func(), error) {
	return nil, nil, nil, errors.New("AFUI Provider pipes are unavailable on this platform")
}
