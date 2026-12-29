-- What the commands of a repository's agents run in: the operator's tools image, `default`, the
-- same with nothing the repository declares prepared, `none`, or an image of the workspace's,
-- `image`.
ALTER TABLE workspace_repositories
ADD COLUMN tooling text NOT NULL DEFAULT 'default'
CHECK (tooling IN ('default', 'none', 'image')),
ADD COLUMN tools_image text,
ADD CONSTRAINT workspace_repositories_tools_image CHECK (
    (tooling = 'image') = (tools_image IS NOT NULL)
);
