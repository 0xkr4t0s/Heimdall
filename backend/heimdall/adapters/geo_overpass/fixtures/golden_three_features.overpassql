[out:json][timeout:90][maxsize:268435456][bbox:49.950000,19.800000,50.120000,20.100000];
nwr["amenity"="place_of_worship"]["religion"="christian"]->.f0;
nwr["waterway"="river"]->.f1;
nwr["railway"="rail"]->.f2;
nwr.f0(around.f1:200)->.f0;
nwr.f0(around.f2:150)->.f0;
.f0 out tags center 501;
