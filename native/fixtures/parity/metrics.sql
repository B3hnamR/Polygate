BEGIN TRANSACTION;
CREATE TABLE requests(time INTEGER,model TEXT,provider TEXT,route TEXT,status INTEGER,ms INTEGER,input INTEGER,output INTEGER,error TEXT,keyId TEXT,accountId TEXT,fault INTEGER);
INSERT INTO "requests" VALUES(1790640000000,'m0','deepai','',200,0,0,0,'','removed','gone',0);
INSERT INTO "requests" VALUES(1790726400000,'m1','zai','direct',499,90,1,3,'','client','one',0);
INSERT INTO "requests" VALUES(1790726400001,'m2','deepai','',503,180,2,6,'{"error":{"message":"Retry in 2"}}','removed','gone',1);
INSERT INTO "requests" VALUES(1790791200000,'m0','zai','direct',200,270,3,9,'','client','one',0);
INSERT INTO "requests" VALUES(1790809200000,'m1','deepai','',429,360,4,12,'','removed','gone',0);
INSERT INTO "requests" VALUES(1790812740000,'m2','zai','direct',200,450,5,15,'','client','one',0);
INSERT INTO "requests" VALUES(1790812740001,'m0','deepai','',499,540,6,18,'','removed','gone',0);
INSERT INTO "requests" VALUES(1790812795000,'m1','zai','direct',503,630,7,21,'{"error":{"message":"Retry in 7"}}','client','one',1);
INSERT INTO "requests" VALUES(1790812799900,'m2','deepai','',200,720,8,24,'','removed','gone',0);
INSERT INTO "requests" VALUES(1790812799999,'m0','zai','direct',429,810,9,27,'','client','one',0);
INSERT INTO "requests" VALUES(1790812800000,'m1','deepai','',200,900,10,30,'','removed','gone',0);
INSERT INTO "requests" VALUES(1790812800001,'m2','zai','direct',499,990,11,33,'','client','one',0);
CREATE TABLE usage_accounts_daily(
  day,
  account TEXT,
  requests,
  errors,
  input,
  output,
  ms
);
INSERT INTO "usage_accounts_daily" VALUES(20725,'gone',1,0,0,0,0);
INSERT INTO "usage_accounts_daily" VALUES(20726,'gone',4,3,20,60,1800);
INSERT INTO "usage_accounts_daily" VALUES(20726,'one',5,3,25,75,2250);
INSERT INTO "usage_accounts_daily" VALUES(20727,'gone',1,0,10,30,900);
INSERT INTO "usage_accounts_daily" VALUES(20727,'one',1,1,11,33,990);
CREATE TABLE usage_daily(
  day,
  model TEXT,
  route TEXT,
  requests,
  errors,
  input,
  output,
  ms
);
INSERT INTO "usage_daily" VALUES(20725,'m0','',1,0,0,0,0);
INSERT INTO "usage_daily" VALUES(20726,'m0','',1,1,6,18,540);
INSERT INTO "usage_daily" VALUES(20726,'m0','direct',2,1,12,36,1080);
INSERT INTO "usage_daily" VALUES(20726,'m1','',1,1,4,12,360);
INSERT INTO "usage_daily" VALUES(20726,'m1','direct',2,2,8,24,720);
INSERT INTO "usage_daily" VALUES(20726,'m2','',2,1,10,30,900);
INSERT INTO "usage_daily" VALUES(20726,'m2','direct',1,0,5,15,450);
INSERT INTO "usage_daily" VALUES(20727,'m1','',1,0,10,30,900);
INSERT INTO "usage_daily" VALUES(20727,'m2','direct',1,1,11,33,990);
CREATE TABLE usage_hourly(hour INTEGER, requests INTEGER,errors INTEGER,input INTEGER,output INTEGER,ms INTEGER);
INSERT INTO "usage_hourly" VALUES(497400,1,0,0,0,0);
INSERT INTO "usage_hourly" VALUES(497424,2,2,3,9,270);
INSERT INTO "usage_hourly" VALUES(497442,1,0,3,9,270);
INSERT INTO "usage_hourly" VALUES(497447,6,4,39,117,3510);
INSERT INTO "usage_hourly" VALUES(497448,2,1,21,63,1890);
CREATE TABLE usage_keys_daily(
  day,
  "key" TEXT,
  requests,
  errors,
  input,
  output,
  ms
);
INSERT INTO "usage_keys_daily" VALUES(20725,'removed',1,0,0,0,0);
INSERT INTO "usage_keys_daily" VALUES(20726,'client',5,3,25,75,2250);
INSERT INTO "usage_keys_daily" VALUES(20726,'removed',4,3,20,60,1800);
INSERT INTO "usage_keys_daily" VALUES(20727,'client',1,1,11,33,990);
INSERT INTO "usage_keys_daily" VALUES(20727,'removed',1,0,10,30,900);
COMMIT;
