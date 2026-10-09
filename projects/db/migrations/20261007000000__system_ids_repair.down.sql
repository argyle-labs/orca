-- The rewritten ids were not addressable and purged rows had none to restore;
-- only the alias table this migration created can be undone.
DROP TABLE IF EXISTS system_id_aliases;
