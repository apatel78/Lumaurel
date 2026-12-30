-- What a credit card earns: {"preset": a card the app knows} or your own {"base", "rates"}, with what a point is worth.
-- Empty: worked out from the card's name.
ALTER TABLE accounts ADD COLUMN card_rewards jsonb;
