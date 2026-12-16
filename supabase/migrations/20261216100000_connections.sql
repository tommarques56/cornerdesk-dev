-- One row per (CornerDesk install, toolkit): the account that install connected, so the
-- composio-proxy keeps each user's connection apart from the others'. The consumer key itself
-- never leaves the function; the table only holds ids and statuses.
create table if not exists public.connections (
  user_token text not null,
  toolkit text not null,
  account_id text not null default '',
  status text not null default 'initiated',
  email text not null default '',
  created_at timestamptz not null default now(),
  primary key (user_token, toolkit)
);

alter table public.connections enable row level security;
-- Only the service role (used by the edge function) reads or writes it.