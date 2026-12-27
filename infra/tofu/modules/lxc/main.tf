# Nightly approved LXC module — unprivileged enforced unconditionally.
resource "proxmox_virtual_environment_container" "this" {
  # Power is managed by Day-2 actions; guest access and networking are set at creation.
  lifecycle {
    ignore_changes = [started, initialization, network_interface]
  }

  node_name     = var.node_name
  vm_id         = var.vmid
  description   = var.description
  unprivileged  = true
  start_on_boot = true
  started       = var.started
  tags          = ["nightly", "managed"]

  cpu {
    cores = var.cpu_cores
  }

  memory {
    dedicated = var.memory_mib
    swap      = 512
  }

  disk {
    datastore_id = var.datastore_id
    size         = var.storage_gib
  }

  operating_system {
    template_file_id = var.template_volid
    type             = var.os_type
  }

  network_interface {
    name     = "eth0"
    bridge   = var.bridge
    firewall = true
  }

  initialization {
    hostname = var.hostname

    dynamic "user_account" {
      for_each = var.ssh_public_key == "" ? [] : [var.ssh_public_key]
      content {
        keys     = [user_account.value]
        password = var.root_unlock_password != "" ? var.root_unlock_password : null
      }
    }

    ip_config {
      ipv4 {
        address = var.ipv4_cidr
        gateway = var.gateway != "" ? var.gateway : null
      }
    }
  }
}
