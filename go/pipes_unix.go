//go:build darwin || linux || freebsd || netbsd || openbsd || dragonfly

package afui

import (
	"os"
	"syscall"
)

func openPipes() (input, output *os.File, restore func(), err error) {
	fd, err := syscall.Dup(int(os.Stdin.Fd()))
	if err != nil {
		return nil, nil, nil, err
	}
	syscall.CloseOnExec(fd)
	flags, _, errno := syscall.Syscall(syscall.SYS_FCNTL, uintptr(fd), syscall.F_GETFL, 0)
	if errno != 0 {
		_ = syscall.Close(fd)
		return nil, nil, nil, errno
	}
	if err := syscall.SetNonblock(fd, true); err != nil {
		_ = syscall.Close(fd)
		return nil, nil, nil, err
	}
	input = os.NewFile(uintptr(fd), "AFUI input")
	inputFile := input
	stdin := os.Stdin
	restoreInput := func() {
		_ = inputFile.Close()
		_, _, _ = syscall.Syscall(syscall.SYS_FCNTL, stdin.Fd(), syscall.F_SETFL, flags)
	}
	out, err := syscall.Dup(int(os.Stdout.Fd()))
	if err != nil {
		restoreInput()
		return nil, nil, nil, err
	}
	syscall.CloseOnExec(out)
	output = os.NewFile(uintptr(out), "AFUI output")
	sink, err := os.OpenFile(os.DevNull, os.O_WRONLY, 0)
	if err != nil {
		restoreInput()
		_ = output.Close()
		return nil, nil, nil, err
	}
	stdout, stderr := os.Stdout, os.Stderr
	os.Stdout, os.Stderr = sink, sink
	restore = func() {
		os.Stdout, os.Stderr = stdout, stderr
		_ = sink.Close()
		_ = output.Close()
		restoreInput()
	}
	return input, output, restore, nil
}
