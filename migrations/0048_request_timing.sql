-- How long each bank request took and what went wrong, to tell a slow source from one that's down.
-- Never the address: SimpleFIN's carries its password.
ALTER TABLE provider_requests ADD COLUMN took_ms integer, ADD COLUMN error text;
