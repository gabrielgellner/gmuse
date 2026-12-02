// gmuse's C interface to Signalsmith Stretch, for key lock (#482): the live stretcher a deck runs
// as it plays, so its speed moves and its pitch does not. Taken from vimtracker's
// `vt-stretch/cpp/wrapper.cpp`, the live half only. Signalsmith Stretch 1.4.0 and Signalsmith
// Linear 0.6.4 are MIT, by Geraint Luff and Signalsmith Audio: see the LICENSE files beside them.
//
// Made and set up off the audio thread, where it allocates all it ever will; after that, started
// again at each seek with `gmuse_live_start`, which seeks the input so the output starts on the
// frame asked for, and fed with `gmuse_live_process`. Each window's work is split across the
// frames between windows, so no one buffer carries a whole window's FFTs.
//
// No call lets a C++ exception out: each catches it and says it failed.

#include "signalsmith-stretch.h"

#include <cstdint>
#include <random>

namespace {

// The random numbers the stretcher draws, from an engine kept beside it rather than inside, so a
// start can reseed it: the library keeps its engine private and seeds it only as it's made.
struct LiveRandom {
	using result_type = std::default_random_engine::result_type;
	static constexpr result_type min() { return std::default_random_engine::min(); }
	static constexpr result_type max() { return std::default_random_engine::max(); }

	// Which engine the next one made draws from: set just before the stretcher is made, as the
	// library makes its engine from a `long` it hands on.
	static thread_local std::default_random_engine *next;

	explicit LiveRandom(long) : engine(next) {}
	result_type operator()() { return (*engine)(); }

	std::default_random_engine *engine;
};

thread_local std::default_random_engine *LiveRandom::next = nullptr;

using LiveStretch = signalsmith::stretch::SignalsmithStretch<float, LiveRandom>;

}

struct GmuseLive {
	std::default_random_engine random;
	LiveStretch *stretch = nullptr;

	~GmuseLive() { delete stretch; }
};

extern "C" {

GmuseLive *gmuse_live_new(int channels, int block, int interval) {
	try {
		auto live = new GmuseLive();
		LiveRandom::next = &live->random;
		live->stretch = new LiveStretch(0);
		LiveRandom::next = nullptr;
		live->stretch->configure(channels, block, interval, true);
		// The library's saved copies of its input and output are filled first as it resets, so
		// it's done here, where allocating is allowed.
		live->stretch->reset();
		return live;
	} catch (...) {
		return nullptr;
	}
}

void gmuse_live_free(GmuseLive *live) {
	delete live;
}

int gmuse_live_seek_length(const GmuseLive *live, float playback_rate) {
	return live->stretch->outputSeekLength(playback_rate);
}

// Reseed it and seek: `length` frames of input, from `gmuse_live_seek_length`, so the next frame
// out of `gmuse_live_process` is the first of them.
int gmuse_live_start(GmuseLive *live, uint64_t seed, const float *const *inputs, int length) {
	try {
		live->random.seed(static_cast<std::default_random_engine::result_type>(seed));
		live->stretch->outputSeek(inputs, length);
		return 1;
	} catch (...) {
		return 0;
	}
}

int gmuse_live_process(
	GmuseLive *live,
	const float *const *inputs, int input_length,
	float *const *outputs, int output_length
) {
	try {
		live->stretch->process(inputs, input_length, outputs, output_length);
		return 1;
	} catch (...) {
		return 0;
	}
}

}
