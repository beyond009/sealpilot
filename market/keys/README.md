# Marketplace public key

`marketplace.pub` goes here: the minisign public key whose secret half is the
`MARKETPLACE_SIGNING_KEY` secret of the `marketplace-signing` environment.
The workflows verify the published index, the revocation list and every
package against this file, and the SealPilot app ships the same key.

Generate the pair offline, once:

```sh
sp-plugin keygen -o marketplace     # marketplace.key (secret), marketplace.pub
```

Commit only `marketplace.pub`. Put the full contents of `marketplace.key`
into the environment secret, keep an offline backup, and delete the local copy.
Rotation is described in docs/security.md.
