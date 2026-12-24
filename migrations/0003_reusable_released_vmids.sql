-- Keep VMIDs unique for live/proposed resources while allowing historical
-- cancelled/deleted resource rows to retain their original VMID for display.
ALTER TABLE resources
    DROP CONSTRAINT IF EXISTS resources_vmid_key;

CREATE UNIQUE INDEX IF NOT EXISTS idx_resources_active_vmid_unique
    ON resources (vmid)
    WHERE vmid IS NOT NULL
      AND observed_state NOT IN ('cancelled', 'deleted');
