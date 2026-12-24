# Nightly approved QEMU/KVM VM module.
resource "proxmox_virtual_environment_vm" "this" {
  node_name       = var.node_name
  vm_id           = var.vmid
  name            = var.hostname
  description     = var.description
  stop_on_destroy = true
  started         = var.started
  tags            = ["nightly", "managed"]

  cpu {
    cores   = var.cpu_cores
    sockets = 1
    # Expose the host CPU features for best performance on the selected node.
    type = "host"
  }

  memory {
    dedicated = var.memory_mib
    floating  = var.memory_mib
  }

  disk {
    datastore_id = var.datastore_id
    interface    = "scsi0"
    size         = var.storage_gib
  }

  dynamic "cdrom" {
    for_each = var.iso_volid != "" ? [var.iso_volid] : []
    content {
      enabled   = true
      file_id   = cdrom.value
      interface = "ide2"
    }
  }

  network_device {
    bridge   = var.bridge
    model    = "virtio"
    firewall = true
  }

  operating_system {
    type = "l26"
  }
}
