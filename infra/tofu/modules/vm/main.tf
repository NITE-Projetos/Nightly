# Nightly approved QEMU/KVM VM module.
resource "proxmox_virtual_environment_vm" "this" {
  lifecycle {
    ignore_changes = [started]
  }

  node_name       = var.node_name
  vm_id           = var.vmid
  name            = var.hostname
  description     = var.description
  stop_on_destroy = true
  started         = var.started
  tags            = ["nightly", "managed"]

  dynamic "clone" {
    for_each = var.template_vmid > 0 ? [var.template_vmid] : []
    content {
      vm_id        = clone.value
      node_name    = var.node_name
      datastore_id = var.datastore_id
      full         = true
    }
  }

  dynamic "agent" {
    for_each = var.template_vmid > 0 ? [1] : []
    content {
      enabled = true
    }
  }

  dynamic "initialization" {
    for_each = var.template_vmid > 0 ? [1] : []
    content {
      datastore_id = var.datastore_id
      ip_config {
        ipv4 {
          address = var.ipv4_cidr
        }
      }
      user_account {
        username = var.ssh_username
        keys     = [var.ssh_public_key]
      }
    }
  }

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
