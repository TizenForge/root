# Self-signed platform packages

This document records how a Samsung Tizen TV decides the privilege level of a
package, and how a TV with a session can trust a self-signed platform certificate. The
test ran on the Samsung S90C with Tizen 7, firmware `T-PTMCDEUC-2000.2`. The
result for the certificate trust is specific to this unit. Do not assume another
model behaves the same.

The TizenForge apps do not need this change. The launcher, the retro games and
ATL use only public privileges. The tizenforge TV session already
performs every platform action directly. This document describes the mechanism
for study. It also serves a future on-TV tool that must hold a platform
privilege by its own signature, for example a store app that installs other
packages.

## How the TV sets the privilege level

A package carries two signatures. `author-signature.xml` is the author
signature. `signature1.xml` is the distributor signature. The distributor
signature sets the privilege level: public, partner or platform.

The library `libcert-svc-vcore.so.2` checks the signatures at install time,
inside the package manager process. The package manager is
`package-manager.service`, a D-Bus activated service that starts for each
install and stops after an idle time. No permanent daemon exists between
installs.

The library decides trust by the SHA1 fingerprint of each signature's root
certificate, not by a chain to a Samsung private key. It reads the fingerprints
from these files, each checked against `/usr/share/cert-svc/schema.xsd`:

- `/usr/share/ca-certificates/fingerprint/fingerprint_list.xml`
- `/usr/share/ca-certificates/fingerprint/fingerprint_list_ext.xml` (if present)

Each file groups fingerprints into domains. The author root must be in the
`tizen-developer` domain. The distributor root must be in a level domain, for
example `tizen-platform`, and must not be in `tizen-developer`. The level domain
of the distributor root sets the level. A missing or wrong domain gives the
install error `Check certificate error [-12]`.

## The Apps2Samsung method

The Apps2Samsung desktop tool signs a package with the Tizen SDK distributor
signers, which it embeds, and installs over SDB. The platform signer is
`tizen-distributor-signer-platform.p12`, and its password is the public SDK
constant `tizenpkcs12passfordsigner`. The signer chains to the root "Tizen Studio
Platform Root Class".

This method needs no trust change, but only on a TV that already trusts the
Tizen Studio platform root. The S90C under test does not trust it. Its
`tizen-platform` domain holds the Tizen Association developer platform root and
the Samsung VD roots, and it has no `fingerprint_list_ext.xml`. A package signed
with the SDK platform signer fails on this TV with error `-12`. The author side
works, because the Tizen Developers Root is in the `tizen-developer` domain.

## The self-signed method for this TV

On this TV a self-signed platform package needs the fingerprint list to trust
the own roots. The steps, all reversible and with no write to the read-only system
partition:

1. Make two self-signed roots: an author root and a distributor root. They must
   be different certificates.
2. Make a copy of `fingerprint_list.xml` on a writable path, for example below
   `/opt`. Add the author root fingerprint to the `tizen-developer` domain. Add
   the distributor root fingerprint to the `tizen-platform` domain. Each
   fingerprint is the SHA1 of the root certificate in DER form, uppercase, with a
   colon between each byte. The file must still pass `schema.xsd`.
3. Bind the copy over the real path in the init mount namespace:

       nsenter -t 1 -m -- mount --bind <copy> \
         /usr/share/ca-certificates/fingerprint/fingerprint_list.xml

   The init namespace is necessary. The tizenforge TV session runs in its own mount
   namespace, so a plain bind there is private and the installer does not see it.
   Enter the init namespace of process 1 first.
4. Sign the package. The author signature uses a leaf that chains to the author
   root. The distributor signature uses a leaf that chains to the distributor
   root. Each signature must embed its leaf and its root.
5. Install the package the normal way with `pkgcmd -i`. The package manager reads
   the bound file, matches both roots, and grants the platform level.

The install records the platform privileges, for example
`http://tizen.org/privilege/packagemanager.admin` and the internal
`default/platform` privilege. A public-signed package never receives these.

## Limits

- The bind mount is kernel state, not a file on disk. A reboot clears it. A
  permanent effect needs a system service that applies the bind at each start,
  because the system partition is read only and part of the signed firmware.
- This changes the device trust policy. The TV then trusts any package that
  chains to the added roots. A Samsung app that checks its own chain can break.
- A firmware update can revert the change or remove the writable files.
- The method needs a TV session in the init namespace. tizenforge gives that session
  from a PC. The method does not create the session; it uses it. A stock retail TV
  without a session entry point cannot use this method.

## What the platform level gives

The platform level removes the signature barrier before a set of high-power
privileges. On this TV these include package administration
(`packagemanager.admin`), system settings and power (`systemsettings.admin`,
`power`, `reboot`, `display`), device internals (the `internal/device/*`,
`internal/sysadmin`, `internal/service` group), and hardware features such as
`mediastorage`, `notification.admin`, `secureelement` and `telephony`.

The platform level does not exceed the TV session. The tizenforge TV session already
performs each of these actions. The platform level only lets an installed app do
them by its own signature, without a TV session. It becomes useful when a
TizenForge app must manage the system by itself, for example install or update
other packages without a PC.
