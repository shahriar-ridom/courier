-- Names saved in the phone's address book, from app-state sync. They win over
-- push names, which the sender chooses.
ALTER TABLE contacts ADD COLUMN full_name TEXT;
