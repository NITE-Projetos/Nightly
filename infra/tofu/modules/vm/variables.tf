variable "node_name" {
  type        = string
  description = "Proxmox target node name (e.g. datacenter01)."
}

variable "vmid" {
  type        = number
  description = "Centrally allocated unique VMID (>= 100 for VM)."
}

variable "hostname" {
  type        = string
  description = "VM name in Proxmox."
}

variable "description" {
  type        = string
  default     = "Managed by Nightly PaaS"
  description = "Description shown in Proxmox UI."
}

variable "iso_volid" {
  type        = string
  default     = ""
  description = "Optional installer ISO volume ID (e.g. local:iso/debian-13.5.0-amd64-DVD-1.iso)."
}

variable "template_vmid" {
  type        = number
  default     = 0
  description = "Proxmox VM template ID; zero retains the legacy ISO path."
}

variable "ssh_public_key" {
  type        = string
  default     = ""
  description = "OpenSSH public key for the cloned VM Cloud-Init user."
}

variable "ssh_username" {
  type        = string
  default     = ""
  description = "Cloud-Init login user for a cloned VM."
}

variable "ipv4_cidr" {
  type        = string
  default     = "dhcp"
  description = "IPv4 configuration for the cloned VM."
}

variable "datastore_id" {
  type        = string
  default     = "local-zfs"
  description = "Proxmox datastore pool for the VM disk."
}

variable "storage_gib" {
  type        = number
  description = "Primary disk size in GiB."
}

variable "cpu_cores" {
  type        = number
  description = "Number of vCPU cores."
}

variable "memory_mib" {
  type        = number
  description = "Dedicated RAM in MiB."
}

variable "bridge" {
  type        = string
  default     = "vmbr0"
  description = "Host network bridge."
}

variable "started" {
  type        = bool
  default     = true
  description = "Whether the VM should be started after creation."
}
