# Infrastructure & OpenTofu Modules (Reserved for Delivery 2)

These directories (`infra/tofu/modules/lxc`, `infra/tofu/modules/vm`, `infra/templates`, `infra/proxy`) are intentionally inactive in Delivery 1.

Per the approved Nightly architecture and safety policy:
- No OpenTofu modules or mutating Proxmox calls are executed in Delivery 1.
- Delivery 2 will add version-pinned `bpg/proxmox` modules and S3-compatible remote state with locking only after explicit authorization from the project owner.
