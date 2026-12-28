-- The labels that put a ticket of the repository ahead of the others, the most urgent first.
ALTER TABLE workspace_repositories
ADD COLUMN priority_labels text[] NOT NULL DEFAULT '{}';

-- Every label the issue carries, for the web UI to rank its ticket.
ALTER TABLE ticket_observations ADD COLUMN labels text[] NOT NULL DEFAULT '{}';
