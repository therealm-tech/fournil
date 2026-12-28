-- Each workspace's own list. The workspaces there already start with the default of the instance
-- configuration, which holds every path that applied to all of them.
ALTER TABLE workspaces
ADD COLUMN sensitive_paths text[] NOT NULL DEFAULT ARRAY[
    '.github/workflows/**',
    '.github/actions/**',
    '.gitlab-ci.yml',
    '.gitlab/ci/**',
    '**/CODEOWNERS',
    '**/.gitmodules',
    '**/.gitattributes',
    '**/Cargo.toml',
    '**/Cargo.lock',
    '**/package.json',
    '**/package-lock.json',
    '**/pnpm-lock.yaml',
    '**/yarn.lock',
    '**/pyproject.toml',
    '**/uv.lock',
    '**/requirements*.txt',
    '**/go.mod',
    '**/go.sum',
    '**/.claude',
    '**/.claude/**',
    '**/CLAUDE.md',
    '**/.agents',
    '**/.agents/**',
    '**/.pi',
    '**/.pi/**',
    '**/AGENTS.md',
    'mise.toml',
    'mise.*.toml',
    '.mise.toml',
    '.mise.*.toml',
    'mise.lock',
    'mise',
    'mise/**',
    '.mise',
    '.mise/**',
    '.config',
    '.config/mise',
    '.config/mise.toml',
    '.config/mise.*.toml',
    '.config/mise.lock',
    '.config/mise/**',
    '.tool-versions'
];

-- Said at each creation: an insertion that forgets it fails rather than leaves the workspace
-- unguarded.
ALTER TABLE workspaces ALTER COLUMN sensitive_paths DROP DEFAULT;

ALTER TABLE workspace_repositories
ADD COLUMN allowed_paths text[] NOT NULL DEFAULT '{}';
