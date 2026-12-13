-- Never edit this file: databases in the field have already run it.
-- Version 11 stores each thread's reasoning effort, or NULL for the model's default.
ALTER TABLE threads ADD COLUMN effort TEXT CHECK (effort IS NULL OR effort IN ('low', 'medium', 'high', 'xhigh', 'max'));
