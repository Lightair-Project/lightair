# Lightair Effect Stack (docs/09-effect-stack.md): the face trackers Lightair's engine calls.
# macOS: liblightair-tracker.dylib (tracking and segmentation on Core ML and Vision) and its
# compiled models in tracker-models. Windows: lightair-tracker.dll on ONNX Runtime with DirectML
# and the ONNX models (cmake/windows-tracker.cmake). The presets, sticker art and shaders in data/ are built into
# the app (lightair-preview, lightair-app).
cmake_minimum_required(VERSION 3.24)

# (WIN32 is only known after project(); the host is: Lightair builds natively on Windows)
if(CMAKE_HOST_WIN32)
  project(lightair-effect-stack VERSION 1.0.0 LANGUAGES C CXX)
  include(cmake/windows-tracker.cmake)
  return()
endif()
project(lightair-effect-stack VERSION 1.0.0 LANGUAGES C CXX OBJC OBJCXX)

set(CMAKE_C_STANDARD 17)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_OSX_DEPLOYMENT_TARGET "14.0" CACHE STRING "")

# Face tracking and segmentation run on Core ML: MediaPipe's face landmarker (478-point mesh),
# YuNet detection and the multiclass selfie segmenter, converted to .mlpackage
# (data/models/coreml, made by tools/convert-coreml.py) and compiled beside the library below.

# Core ML models, compiled to .mlmodelc.
set(COREML_OUT "${CMAKE_BINARY_DIR}/coreml")
set(COREML_COMPILED "")
foreach(m selfie_multiclass_256 face_detection_yunet face_landmarks_478
    person_detection_mediapipe_2023mar pose_estimation_mediapipe_2023mar handpose_estimation_mediapipe_2023feb)
  set(pkg "${CMAKE_SOURCE_DIR}/data/models/coreml/${m}.mlpackage")
  if(NOT EXISTS "${pkg}")
    message(FATAL_ERROR "missing ${pkg}: run tools/convert-coreml.py")
  endif()
  file(GLOB_RECURSE pkg_files "${pkg}/*")
  add_custom_command(OUTPUT "${COREML_OUT}/${m}.mlmodelc/coremldata.bin"
    COMMAND "${CMAKE_COMMAND}" -E rm -rf "${COREML_OUT}/${m}.mlmodelc"
    COMMAND xcrun coremlcompiler compile "${pkg}" "${COREML_OUT}" > /dev/null
    DEPENDS ${pkg_files} VERBATIM)
  list(APPEND COREML_COMPILED "${COREML_OUT}/${m}.mlmodelc/coremldata.bin")
endforeach()
add_custom_target(coreml-models DEPENDS ${COREML_COMPILED})

# The trackers (faces, segmentation, people, bodies through Core ML and Vision): Lightair's
# engine calls their C API directly (lightair-host's tracker.rs). The compiled models sit beside
# the library, in tracker-models.
add_library(lightair-tracker SHARED
  src/tracker/tracker-core.cpp
  src/tracker/tracker-util.cpp
  src/tracker/pigment-calib.cpp
  src/tracker/mediapipe.cpp
  src/tracker/backend-coreml.mm
  src/tracker/coreml-common.mm
  src/tracker/segmenter-coreml.mm
  src/tracker/person-vision.mm
  src/tracker/body-mediapipe.cpp
  src/tracker/body-tracker.cpp
  src/tracker/body-coreml.mm
)
target_compile_definitions(lightair-tracker PRIVATE BEAUTY_TRACKER_COREML)
target_include_directories(lightair-tracker PRIVATE src src/tracker)
target_compile_options(lightair-tracker PRIVATE -Wall -Wno-unused-parameter -Wno-missing-field-initializers)
# The Objective-C++ sources keep their Core ML and Vision objects under ARC: without it the models
# are freed as soon as they load (coreml-common.hpp refuses to build without it).
target_compile_options(lightair-tracker PRIVATE $<$<COMPILE_LANGUAGE:OBJCXX>:-fobjc-arc>)
target_link_libraries(lightair-tracker PRIVATE "-framework Foundation" "-framework CoreVideo" "-framework CoreGraphics"
  "-framework Vision" "-framework CoreML" "-framework Accelerate" "-framework CoreMedia")
set_target_properties(lightair-tracker PROPERTIES INSTALL_NAME_DIR "@rpath")
add_dependencies(lightair-tracker coreml-models)
add_custom_command(TARGET lightair-tracker POST_BUILD
  COMMAND "${CMAKE_COMMAND}" -E rm -rf "$<TARGET_FILE_DIR:lightair-tracker>/tracker-models"
  COMMAND "${CMAKE_COMMAND}" -E copy_directory "${COREML_OUT}" "$<TARGET_FILE_DIR:lightair-tracker>/tracker-models")
