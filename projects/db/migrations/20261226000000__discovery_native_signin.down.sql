DROP TABLE foreign_meshes;
ALTER TABLE mesh_discovery DROP COLUMN tls_fp;
ALTER TABLE mesh_discovery DROP COLUMN api;
ALTER TABLE mesh_discovery DROP COLUMN mesh_name;
ALTER TABLE mesh_discovery DROP COLUMN mesh_fp;
ALTER TABLE mesh_discovery DROP COLUMN mesh_id;
ALTER TABLE sessions DROP COLUMN client;
