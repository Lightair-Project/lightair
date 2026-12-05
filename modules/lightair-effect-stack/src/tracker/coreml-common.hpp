// Core ML plumbing for the macOS build (Objective-C++ only): compiled models (.mlmodelc, made
// from data/models/coreml/*.mlpackage at build time) are loaded once and shared by every Lightair Effect Stack
// filter; each user has its own BGRA input buffer and results.
#pragma once

#import <CoreML/CoreML.h>
#import <CoreVideo/CoreVideo.h>

/* The models and results below are strong references: without ARC they'd be freed as soon as
 * they're made, and the next prediction is sent to whatever took their memory. */
#if !__has_feature(objc_arc)
#error "the trackers' Objective-C++ needs ARC (-fobjc-arc)"
#endif

#include <cstdint>
#include <initializer_list>
#include <memory>
#include <string>
#include <vector>

namespace beauty {

struct CoreMLShared;

class CoreMLRunner {
public:
	CoreMLRunner() = default;
	~CoreMLRunner();
	CoreMLRunner(const CoreMLRunner &) = delete;
	CoreMLRunner &operator=(const CoreMLRunner &) = delete;

	/* Loads (or reuses) the compiled model and makes a w x h BGRA input for its "image" input.
	 * False, logged, when the model is missing or doesn't load, or has no w x h "image" input or
	 * one of `outputs`. */
	bool open(const std::string &path, int w, int h, std::initializer_list<const char *> outputs);
	/* Loaded, and nothing has failed in it since: an exception from Core ML (caught, logged once)
	 * turns the runner off for good. */
	explicit operator bool() const { return shared && !failed; }

	/* Write the input pixels (B, G, R, A) between lock_input and unlock_input. */
	uint8_t *lock_input(size_t &stride);
	void unlock_input();

	/* Runs the model on the input; outputs stay readable until the next run. False when it
	 * fails or the runner is off. */
	bool run();
	/* Copies a multi-array output, any layout / fp16 / fp32, into a contiguous float vector. */
	bool read(const char *name, std::vector<float> &out) const;

private:
	void fail(const char *what, NSException *e) const;

	std::shared_ptr<CoreMLShared> shared;
	std::string model_name; /* the model's file name, for the log */
	mutable bool failed = false;
	CVPixelBufferRef pixels = nullptr;
	id<MLFeatureProvider> input = nil;
	id<MLFeatureProvider> result = nil;
};

} // namespace beauty
