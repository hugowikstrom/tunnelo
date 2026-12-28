//go:build linux || darwin

package klient

// Stoppa behövs bara på Windows, där filen är låst medan tjänsten kör.
func Stoppa() error { return nil }
