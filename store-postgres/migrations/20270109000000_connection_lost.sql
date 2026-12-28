-- Set on a run asked to stop because its workspace no longer reaches the repository.
ALTER TABLE runs ADD COLUMN connection_lost boolean NOT NULL DEFAULT FALSE;
