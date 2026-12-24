package main

// The signature on a release's SHA256SUMS, as minisign 2 writes it: the CI
// signs it (.github/workflows/build.yml) and the updater believes no checksum
// list that doesn't verify.

import (
	"crypto/sha256"
	_ "embed"
	"encoding/base64"
	"errors"
	"os"
	"strings"

	"github.com/cloudflare/circl/sign/slhdsa"
)

// releaseKey is Relay's release public key, in minisign's file format. A
// variable so tests can sign with their own.
//
//go:embed build/relay-release.pub
var releaseKey string

const (
	// minisign 2's tag for SLH-DSA-SHA2-128s, and the context it signs with.
	minisignAlg     = "SL"
	minisignContext = "minisign"
	trustedPrefix   = "trusted comment: "
)

var errBadSignature = errors.New("this release's checksum list isn't signed by Relay's release key; nothing was installed")

// minisignLine is the base64 line under a minisign comment: the algorithm,
// an 8-byte key ID, then the key or signature itself.
func minisignLine(line string) (keyID, body []byte, err error) {
	b, err := base64.StdEncoding.DecodeString(strings.TrimSpace(line))
	if err != nil || len(b) < 10 || string(b[:2]) != minisignAlg {
		return nil, nil, errBadSignature
	}
	return b[2:10], b[10:], nil
}

// verifyMinisign checks a .minisig over data against a public key file and
// returns the signed trusted comment.
func verifyMinisign(pubFile string, data []byte, sigFile string) (string, error) {
	pub := strings.Split(strings.TrimSpace(pubFile), "\n")
	keyID, raw, err := minisignLine(pub[len(pub)-1])
	if err != nil {
		return "", err
	}
	key := slhdsa.PublicKey{ID: slhdsa.SHA2_128s}
	if err := key.UnmarshalBinary(raw); err != nil {
		return "", errBadSignature
	}
	lines := strings.Split(strings.ReplaceAll(sigFile, "\r\n", "\n"), "\n")
	if len(lines) < 3 || !strings.HasPrefix(lines[2], trustedPrefix) {
		return "", errBadSignature
	}
	sigID, sig, err := minisignLine(lines[1])
	if err != nil || string(sigID) != string(keyID) {
		return "", errBadSignature
	}
	// Signed: the file's SHA-256, then the trusted comment.
	comment := strings.TrimPrefix(lines[2], trustedPrefix)
	digest := sha256.Sum256(data)
	msg := append(digest[:], comment...)
	if !slhdsa.Verify(&key, slhdsa.NewMessage(msg), sig, []byte(minisignContext)) {
		return "", errBadSignature
	}
	return comment, nil
}

// verifyRelease checks that sumsFile is the list Relay signed for version.
// The comment names the release, so an older signed list can't be passed off
// as a newer one.
func verifyRelease(sumsFile, sigFile, version string) error {
	sums, err := os.ReadFile(sumsFile)
	if err != nil {
		return err
	}
	sig, err := os.ReadFile(sigFile)
	if err != nil {
		return err
	}
	comment, err := verifyMinisign(releaseKey, sums, string(sig))
	if err != nil {
		return err
	}
	if comment != "Relay v"+version+" SHA256SUMS" {
		return errors.New("this release's checksum list was signed for another version; nothing was installed")
	}
	return nil
}
