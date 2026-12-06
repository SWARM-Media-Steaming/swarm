-- Routing hints are served from the signaling hub's short-lived memory.
DELETE FROM device_metadata WHERE key = 'peer_addr';
UPDATE device_activations
    SET metadata_json = CAST((CAST(metadata_json AS JSONB) - 'peer_addr') AS TEXT)
    WHERE CAST(metadata_json AS JSONB) ? 'peer_addr';
