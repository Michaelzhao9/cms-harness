-- Willowbank Family Clinic — SQLite schema, as Django 4.2's migrations left it (python manage.py sqlmigrate ...).
-- Datetimes are UTC text 'YYYY-MM-DD HH:MM:SS[.ffffff]' (USE_TZ = True); dates are 'YYYY-MM-DD'.
-- Only the tables the portal uses are here; contenttypes, permissions, groups and admin log were dropped
-- when the Django admin was turned off.

CREATE TABLE "django_migrations" ("id" integer NOT NULL PRIMARY KEY AUTOINCREMENT, "app" varchar(255) NOT NULL, "name" varchar(255) NOT NULL, "applied" datetime NOT NULL);
CREATE TABLE "auth_user" ("id" integer NOT NULL PRIMARY KEY AUTOINCREMENT, "password" varchar(128) NOT NULL, "last_login" datetime NULL, "is_superuser" bool NOT NULL, "username" varchar(150) NOT NULL UNIQUE, "last_name" varchar(150) NOT NULL, "email" varchar(254) NOT NULL, "is_staff" bool NOT NULL, "is_active" bool NOT NULL, "date_joined" datetime NOT NULL, "first_name" varchar(150) NOT NULL);
CREATE TABLE "django_session" ("session_key" varchar(40) NOT NULL PRIMARY KEY, "session_data" text NOT NULL, "expire_date" datetime NOT NULL);
CREATE INDEX "django_session_expire_date_a5c62663" ON "django_session" ("expire_date");
CREATE TABLE "clinic_specialty" ("id" integer NOT NULL PRIMARY KEY AUTOINCREMENT, "name" varchar(100) NOT NULL, "slug" varchar(50) NOT NULL UNIQUE);
CREATE TABLE "clinic_doctor" ("id" integer NOT NULL PRIMARY KEY AUTOINCREMENT, "slug" varchar(50) NOT NULL UNIQUE, "first_name" varchar(100) NOT NULL, "last_name" varchar(100) NOT NULL, "bio" text NOT NULL, "languages" varchar(200) NOT NULL, "accepting_new_patients" bool NOT NULL, "specialty_id" bigint NOT NULL REFERENCES "clinic_specialty" ("id") DEFERRABLE INITIALLY DEFERRED);
CREATE INDEX "clinic_doctor_specialty_id_7c1b2f0e" ON "clinic_doctor" ("specialty_id");
CREATE TABLE "clinic_patient" ("id" integer NOT NULL PRIMARY KEY AUTOINCREMENT, "date_of_birth" date NOT NULL, "phone" varchar(20) NOT NULL, "user_id" integer NOT NULL UNIQUE REFERENCES "auth_user" ("id") DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE "clinic_appointment" ("id" integer NOT NULL PRIMARY KEY AUTOINCREMENT, "starts_at" datetime NOT NULL, "duration_minutes" smallint unsigned NOT NULL CHECK ("duration_minutes" >= 0), "reason" text NOT NULL, "status" varchar(10) NOT NULL, "created_at" datetime NOT NULL, "cancelled_at" datetime NULL, "doctor_id" bigint NOT NULL REFERENCES "clinic_doctor" ("id") DEFERRABLE INITIALLY DEFERRED, "patient_id" bigint NOT NULL REFERENCES "clinic_patient" ("id") DEFERRABLE INITIALLY DEFERRED);
CREATE INDEX "clinic_appointment_doctor_id_3b8e1d55" ON "clinic_appointment" ("doctor_id");
CREATE INDEX "clinic_appointment_patient_id_9a40c7e2" ON "clinic_appointment" ("patient_id");
CREATE INDEX "clinic_appointment_starts_at_5d2f7a19" ON "clinic_appointment" ("starts_at");
