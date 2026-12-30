ALTER TABLE plugin_installs ADD COLUMN source TEXT NOT NULL DEFAULT 'release' CHECK (source IN ('release','sideload'));
