variable "node_name" {
  type        = string
  description = "Proxmox target node name (e.g. datacenter01)."
}

variable "vmid" {
  type        = number
  description = "Centrally allocated unique VMID (>= 200 for LXC)."
}

variable "hostname" {
  type        = string
  description = "Container hostname."
}

variable "description" {
  type        = string
  default     = "Managed by Nightly PaaS"
  description = "Description shown in Proxmox UI."
}

variable "template_volid" {
  type        = string
  description = "Approved Proxmox vztmpl volume ID (e.g. local:vztmpl/alpine-3.24-...tar.xz)."
}

variable "os_type" {
  type        = string
  default     = "debian"
  description = "Container OS type (alpine, debian, ubuntu)."
}

variable "datastore_id" {
  type        = string
  default     = "local-zfs"
  description = "Proxmox datastore pool for the root disk."
}

variable "storage_gib" {
  type        = number
  description = "Root disk size in GiB."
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

variable "ipv4_cidr" {
  type        = string
  default     = "dhcp"
  description = "IPv4 address in CIDR notation or 'dhcp'."
}

variable "gateway" {
  type        = string
  default     = ""
  description = "Optional IPv4 gateway when using a static address."
}

variable "ssh_public_key" {
  type        = string
  default     = ""
  description = "Optional OpenSSH public key installed for root at creation time."
}

variable "started" {
  type        = bool
  default     = true
  description = "Whether the container should be started after creation."
}

variable "root_unlock_password" {
  type        = string
  default     = ""
  sensitive   = true
  description = "Ephemeral CSPRNG password set at creation so non-PAM guests (e.g. Alpine) unlock root in /etc/shadow for passwordless SSH public-key login."
}
