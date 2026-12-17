# cmake-rs passes the static CRT flags as CMAKE_C_FLAGS_RELEASE when it
# selects Visual Studio automatically. That replaces CMake's optimization
# defaults. Keep the CRT selection and any explicit optimization level.
if(CMAKE_PROJECT_NAME STREQUAL "libjpeg-turbo" AND
   CMAKE_GENERATOR MATCHES "^Visual Studio " AND
   CMAKE_C_FLAGS_RELEASE MATCHES "(^| )[-/]MT( |$)" AND
   NOT CMAKE_C_FLAGS_RELEASE MATCHES "(^| )[-/]O")
  set(CMAKE_C_FLAGS_RELEASE "${CMAKE_C_FLAGS_RELEASE} /O2 /Gy /DNDEBUG"
      CACHE STRING "C compiler flags for Release builds" FORCE)
endif()
