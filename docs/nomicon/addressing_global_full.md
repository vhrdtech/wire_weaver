---
level: nomicon
---

# Global paths by crate and version

A [[request]] can call a reusable trait without knowing where it sits in the device's API. It can put a device to sleep
through its power management trait, or read the firmware version of any device. Instead of an absolute path, it carries the
trait's identity. This page shows the long form, `GlobalFull`.

## What a request carries

A `GlobalFull` path has three parts:

- the trait's crate name and version, a `FullVersion`;
- the trait's name in that crate, since a crate can define several (`ww_dfu` has five);
- the path from the trait's root.

The device finds the trait wherever it sits in its tree and continues from there. Its crate must be the requested
one at a protocol compatible version: the major number must match, and before 1.0 the minor number too. The trait's
name must be the requested one. When a trait is implemented several times, the first one in the tree answers, depth
first, in [[resource]] index order.

The crate name is a string, so this is the largest form. In the table of [Paths](addressing_paths.md#what-a-path-costs),
`Clock::now` takes 23 bytes this way and 5 on an absolute path.

## A device whose API the host doesn't know

A global path does not depend on the device's own API or its version. A host built against a new API can still reboot
a device that runs an old one into its updater, or read its info traits. The host connects with `traits_only` and
calls through a trait [[client]]:

```rust
--8<-- "tests/cross_version/src/lib.rs:global_attachment"
```

A `traits_only` [[connection]] refuses absolute paths with `Error::AbsolutePathInTraitsOnly`: without the device's API
they could mean anything. `ww dfu reboot` does exactly this. [Trait attachments](attachments.md) explains the handle
the call goes through.

A global path can't reach a trait under an [[array]]: it has no index to select one. [Resolving](addressing_resolving.md)
says how a client works around it.
