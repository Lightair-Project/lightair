// Portable implementation of face-tracker.h.
//
// Two worker threads (landmarks, person segmentation) each take at most one frame at a
// time; the platform backend does the analysis. Here we keep everything that must behave
// identically on every OS:
//   * rigid + shape One-Euro smoothing (head motion follows instantly, shape stays steady)
//   * per-frame result history with interpolation / short extrapolation (frame sync)
//   * cheek skin-colour sampling for the adaptive skin mask
//   * temporal smoothing of the person mask

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "backend.hpp"
#include "segmenter.hpp"
#if defined(__APPLE__)
#include "person-vision.hpp"
#endif
#include "pigment-calib.hpp"
#include "tracker-util.hpp"
#include "face-tracker.h"

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

using namespace beauty;

namespace {

uint64_t now_ns()
{
	return (uint64_t)std::chrono::duration_cast<std::chrono::nanoseconds>(
		       std::chrono::steady_clock::now().time_since_epoch())
		.count();
}

const uint64_t PRESENT_TIMEOUT_NS = 350000000ULL;
const int HISTORY = 8;

/* ---------- One-Euro filter (Casiez et al. 2012) ---------- */

struct Euro {
	float x = 0, dx = 0;
};
struct EuroCfg {
	float min_cutoff, beta;
	float d_cutoff = 1.0f; /* how quickly the speed estimate follows */
};

float euro_alpha(float cutoff, float dt)
{
	float tau = 1.0f / (2.0f * (float)M_PI * cutoff);
	return 1.0f / (1.0f + tau / dt);
}

float euro_step(Euro &s, EuroCfg c, float x, float dt)
{
	float dx = (x - s.x) / dt;
	s.dx += euro_alpha(c.d_cutoff, dt) * (dx - s.dx);
	float cutoff = c.min_cutoff + c.beta * std::fabs(s.dx);
	s.x += euro_alpha(cutoff, dt) * (x - s.x);
	return s.x;
}

/* Tuned with tests/jitter.c + tests/lag.c (analysis px, radians, IOD units). */
const EuroCfg CFG_CENTER = {1.5f, 0.20f};
const EuroCfg CFG_ANGLE = {1.0f, 1.0f};
const EuroCfg CFG_SCALE = {0.8f, 0.05f};
const EuroCfg CFG_SHAPE = {0.6f, 0.35f};
/* Eyelids and lips: a blink closes the lid in ~100 ms and makeup sits right on these edges, so they
 * must follow at once. A quick speed estimate (8 Hz) and a steep beta open the filter as soon as
 * they move; at rest they are still held at ~1.5 Hz. */
const EuroCfg CFG_FEATURE = {1.5f, 6.0f, 8.0f};

/* MediaPipe mesh indices of the eyelid outlines, the rings around them and the lip outlines. */
bool mesh_feature_point(int i)
{
	static bool table[FT_MESH_POINTS];
	static bool init = [] {
		static const int ids[] = {
			/* eyes: lid outlines, then the ring outside each */
			33, 7, 163, 144, 145, 153, 154, 155, 133, 173, 157, 158, 159, 160, 161, 246, 263, 249, 390, 373,
			374, 380, 381, 382, 362, 398, 384, 385, 386, 387, 388, 466, 130, 25, 110, 24, 23, 22, 26, 112,
			243, 190, 56, 28, 27, 29, 30, 247, 359, 255, 339, 254, 253, 252, 256, 341, 463, 414, 286, 258,
			257, 259, 260, 467,
			/* lips: outer and inner outlines */
			61, 146, 91, 181, 84, 17, 314, 405, 321, 375, 291, 409, 270, 269, 267, 0, 37, 39, 40, 185, 78,
			95, 88, 178, 87, 14, 317, 402, 318, 324, 308, 415, 310, 311, 312, 13, 82, 81, 80, 191};
		for (int id : ids)
			table[id] = true;
		return true;
	}();
	(void)init;
	return i >= 0 && i < FT_MESH_POINTS && table[i];
}

ft_point region_centroid(const ft_face &f, int r)
{
	ft_point c = {0, 0};
	int n = f.region_count[r];
	for (int i = 0; i < n; i++) {
		c.x += f.pts[f.region_start[r] + i].x;
		c.y += f.pts[f.region_start[r] + i].y;
	}
	if (n) {
		c.x /= n;
		c.y /= n;
	}
	return c;
}

ft_point all_centroid(const ft_face &f)
{
	ft_point c = {0, 0};
	for (int i = 0; i < f.num_points; i++) {
		c.x += f.pts[i].x;
		c.y += f.pts[i].y;
	}
	if (f.num_points) {
		c.x /= f.num_points;
		c.y /= f.num_points;
	}
	return c;
}

/* Mean Cb/Cr of two cheek patches (points in frame pixels). */
bool sample_skin(const ft_face &f, const uint8_t *bgra, int stride, int w, int h, float out[2])
{
	if (!f.region_count[FT_LEFT_EYE] || !f.region_count[FT_RIGHT_EYE] || !f.region_count[FT_OUTER_LIPS])
		return false;
	ft_point e1 = region_centroid(f, FT_LEFT_EYE), e2 = region_centroid(f, FT_RIGHT_EYE);
	ft_point m = region_centroid(f, FT_OUTER_LIPS);
	ft_point mid = {(e1.x + e2.x) * 0.5f, (e1.y + e2.y) * 0.5f};
	float iod = std::hypot(e2.x - e1.x, e2.y - e1.y);
	int half = (int)std::fmax(1.0f, iod * 0.06f);
	double sum_cb = 0, sum_cr = 0;
	int count = 0;
	for (ft_point e : {e1, e2}) {
		int px = (int)(e.x + (m.x - mid.x) * 0.55f + (e.x - mid.x) * 0.2f);
		int py = (int)(e.y + (m.y - mid.y) * 0.55f + (e.y - mid.y) * 0.2f);
		for (int y = py - half; y <= py + half; y++) {
			if (y < 0 || y >= h)
				continue;
			const uint8_t *row = bgra + (size_t)y * stride;
			for (int x = px - half; x <= px + half; x++) {
				if (x < 0 || x >= w)
					continue;
				float b = row[x * 4] / 255.0f, g = row[x * 4 + 1] / 255.0f, r = row[x * 4 + 2] / 255.0f;
				float luma = 0.299f * r + 0.587f * g + 0.114f * b;
				if (luma < 0.06f || luma > 0.97f)
					continue;
				sum_cb += 0.5 - 0.168736 * r - 0.331264 * g + 0.5 * b;
				sum_cr += 0.5 + 0.5 * r - 0.418688 * g - 0.081312 * b;
				count++;
			}
		}
	}
	if (count < 8)
		return false;
	out[0] = (float)(sum_cb / count);
	out[1] = (float)(sum_cr / count);
	return true;
}

/* Single-slot worker: at most one queued frame, newest wins. */
struct Worker {
	std::thread thread;
	std::mutex m;
	std::condition_variable cv;
	bool has_job = false, quit = false;
	std::vector<uint8_t> buf;
	int w = 0, h = 0;
	uint64_t id = 0, ts = 0;
	std::atomic<bool> busy{false};
};

} // namespace

struct face_tracker {
	/* Models load on the worker threads (DirectML session creation takes ~1 s), so creating
	 * the tracker never blocks the host. Each worker stays "busy" until its models are ready, so
	 * frames submitted meanwhile are simply dropped. */
	std::string models_dir;
	std::unique_ptr<TrackerBackend> backend;
	std::unique_ptr<SkinSegmenter> segmenter;
	std::atomic<bool> backend_ready{false};
	Worker lm, seg;
	std::atomic<bool> seg_enabled{false};
	std::atomic<bool> seg_fast{false};
#if defined(__APPLE__)
	std::unique_ptr<PersonVision> person_vision;
#endif
	std::atomic<bool> person_enabled{false};
	std::atomic<int> person_quality{1};

	/* results */
	std::mutex res_m;
	std::condition_variable res_cv;
	uint64_t processed_id = 0;
	ft_face hist[HISTORY];
	int hist_count = 0, hist_head = 0;
	uint64_t last_seen_ns = 0;
	float mean_ms = 0, detect_ratio = 0;
	/* the newest analysed frame before smoothing (face_tracker_get_raw): its points normalised,
	 * whether a face was found, its time, its size, and how many frames were analysed */
	ft_face raw;
	bool raw_found = false;
	uint64_t raw_serial = 0, raw_ts = 0;
	uint32_t raw_w = 0, raw_h = 0;

	/* smoothing state (landmark worker only) */
	Euro e_cx, e_cy, e_ang, e_scale;
	Euro e_shape[FT_MAX_POINTS * 2];
	Euro e_cbcr[2];
	int euro_count = 0;
	uint64_t euro_ts = 0;
	bool skin_valid = false;

	/* skin / person mask: RGBA8 (R skin, G face skin, B hair, A person) */
	std::mutex mask_m;
	std::vector<uint8_t> mask;
	uint32_t mask_w = 0, mask_h = 0;
	uint64_t mask_serial = 0;
	/* person mask (8-bit), for the background: Apple Vision's on macOS (finer than the multiclass
	 * one), elsewhere the multiclass one's person */
	std::vector<uint8_t> person;
	uint32_t person_w = 0, person_h = 0;
	uint64_t person_serial = 0;
	uint64_t person_ts = 0;
	/* the newest multiclass mask before temporal smoothing (face_tracker_copy_mask) */
	std::vector<uint8_t> mask_raw;
	uint32_t mask_raw_w = 0, mask_raw_h = 0;
	uint64_t mask_raw_serial = 0, mask_raw_ts = 0;
	std::vector<float> person_luma;   /* the last frame's mean luma per mask tile */
	std::vector<float> mask_luma, mask_motion; /* the same for the multiclass mask */
	std::atomic<bool> seg_every{false};  /* segment every new frame (a background effect is on) */
	std::vector<float> person_motion; /* how much each tile of the picture moved, 0..1 */

	/* skin pigment basis (melanin / hemoglobin), recalibrated every ~2 s */
	PigmentBasis pigment = pigment_prior_basis();
	bool pigment_calibrated = false;
	uint64_t pigment_next_ns = 0;
	uint64_t seg_last_ns = 0;
	double wait_sum = 0, wait_max = 0; /* LIGHTAIR_TRACKER_PROFILE */
	int wait_n = 0, wait_late = 0;

	void smooth(ft_face &f, uint64_t ts);
	void run_landmarks();
	void run_segmentation();
};

void face_tracker::smooth(ft_face &f, uint64_t ts)
{
	ft_point c = all_centroid(f);
	ft_point e1 = ft_eye_anchor(&f, 0), e2 = ft_eye_anchor(&f, 1);
	if (e1.x > e2.x)
		std::swap(e1, e2);
	float scale = std::fmax(std::hypot(e2.x - e1.x, e2.y - e1.y), 1.0f);
	float ang = std::atan2(e2.y - e1.y, e2.x - e1.x);
	float dt = euro_ts ? (float)((double)(ts - euro_ts) / 1e9) : 0.0f;
	bool reset = euro_count != f.num_points || dt <= 0.0f || dt > 0.5f;

	if (reset) {
		e_cx = {c.x, 0};
		e_cy = {c.y, 0};
		e_ang = {ang, 0};
		e_scale = {scale, 0};
	} else {
		while (ang - e_ang.x > (float)M_PI)
			ang -= 2.0f * (float)M_PI;
		while (ang - e_ang.x < -(float)M_PI)
			ang += 2.0f * (float)M_PI;
	}
	float cs = std::cos(ang), sn = std::sin(ang);
	float sx[FT_MAX_POINTS], sy[FT_MAX_POINTS];
	for (int i = 0; i < f.num_points; i++) {
		float dx = f.pts[i].x - c.x, dy = f.pts[i].y - c.y;
		sx[i] = (dx * cs + dy * sn) / scale;
		sy[i] = (-dx * sn + dy * cs) / scale;
	}
	if (reset) {
		for (int i = 0; i < f.num_points; i++) {
			e_shape[i * 2] = {sx[i], 0};
			e_shape[i * 2 + 1] = {sy[i], 0};
		}
	} else {
		c.x = euro_step(e_cx, CFG_CENTER, c.x, dt);
		c.y = euro_step(e_cy, CFG_CENTER, c.y, dt);
		ang = euro_step(e_ang, CFG_ANGLE, ang, dt);
		scale = euro_step(e_scale, CFG_SCALE, scale, dt);
		bool feature[FT_MAX_POINTS] = {};
		for (int r : {FT_LEFT_EYE, FT_RIGHT_EYE, FT_OUTER_LIPS, FT_INNER_LIPS})
			for (int i = 0; i < f.region_count[r]; i++)
				feature[f.region_start[r] + i] = true;
		for (int i = 0; i < f.region_count[FT_MESH]; i++)
			feature[f.region_start[FT_MESH] + i] = mesh_feature_point(i);
		for (int i = 0; i < f.num_points; i++) {
			const EuroCfg &cfg = feature[i] ? CFG_FEATURE : CFG_SHAPE;
			sx[i] = euro_step(e_shape[i * 2], cfg, sx[i], dt);
			sy[i] = euro_step(e_shape[i * 2 + 1], cfg, sy[i], dt);
		}
		cs = std::cos(ang);
		sn = std::sin(ang);
	}
	for (int i = 0; i < f.num_points; i++) {
		f.pts[i].x = c.x + (sx[i] * cs - sy[i] * sn) * scale;
		f.pts[i].y = c.y + (sx[i] * sn + sy[i] * cs) * scale;
	}
	euro_count = f.num_points;
	euro_ts = ts;
}

void face_tracker::run_landmarks()
{
#if defined(BEAUTY_TRACKER_COREML)
	guarded("loading the face models", [this] { backend = create_coreml_backend(models_dir); });
#elif !defined(BEAUTY_TRACKER_VISION)
	guarded("loading the face models", [this] { backend = create_onnx_backend(models_dir); });
#endif
	backend_ready = true;
	bool off = false; /* tracking threw once: no more faces from this tracker */
	lm.busy = false;
	for (;;) {
		std::unique_lock<std::mutex> lk(lm.m);
		lm.cv.wait(lk, [this] { return lm.has_job || lm.quit; });
		if (lm.quit)
			return;
		lm.has_job = false;
		lk.unlock();

		uint64_t t0 = now_ns();
		const uint8_t *buf = lm.buf.data();
		int w = lm.w, h = lm.h;
		ft_face f;
		memset(&f, 0, sizeof(f));
		bool full = false;
		bool ok = false;
		if (backend && !off && !guarded("face tracking", [&] { ok = backend->detect(buf, w, h, w * 4, f, full); }))
			off = true, ok = false;
		ok = ok && f.num_points > 10 && f.region_count[FT_LEFT_EYE] && f.region_count[FT_RIGHT_EYE];
		if (ok)
			f.skin_valid = sample_skin(f, buf, w * 4, w, h, f.skin_cbcr);

		std::lock_guard<std::mutex> g(res_m);
		raw_serial++;
		raw_found = ok;
		raw_ts = lm.ts;
		raw_w = (uint32_t)w;
		raw_h = (uint32_t)h;
		if (ok) {
			raw = f;
			for (int i = 0; i < raw.num_points; i++) {
				raw.pts[i].x /= w;
				raw.pts[i].y /= h;
			}
			raw.valid = true;
			raw.present = true;
			raw.frame_id = lm.id;
			raw.timestamp_ns = lm.ts;
			smooth(f, lm.ts);
			for (int i = 0; i < f.num_points; i++) {
				f.pts[i].x /= w;
				f.pts[i].y /= h;
			}
			if (f.skin_valid) { /* skin colour drifts slowly; heavy smoothing avoids mask flicker */
				if (!skin_valid) {
					e_cbcr[0].x = f.skin_cbcr[0];
					e_cbcr[1].x = f.skin_cbcr[1];
				} else {
					e_cbcr[0].x += 0.08f * (f.skin_cbcr[0] - e_cbcr[0].x);
					e_cbcr[1].x += 0.08f * (f.skin_cbcr[1] - e_cbcr[1].x);
				}
				skin_valid = true;
			}
			f.skin_valid = skin_valid;
			f.skin_cbcr[0] = e_cbcr[0].x;
			f.skin_cbcr[1] = e_cbcr[1].x;
			f.valid = true;
			f.frame_id = lm.id;
			f.timestamp_ns = lm.ts;
			hist[hist_head] = f;
			hist_head = (hist_head + 1) % HISTORY;
			if (hist_count < HISTORY)
				hist_count++;
			last_seen_ns = now_ns();
		}
		float ms = (float)((double)(now_ns() - t0) / 1e6);
		mean_ms = mean_ms > 0.0f ? mean_ms + 0.05f * (ms - mean_ms) : ms;
		detect_ratio += 0.05f * ((full ? 1.0f : 0.0f) - detect_ratio);
		processed_id = lm.id;
		lm.busy = false;
		res_cv.notify_all();
	}
}

static const int PERSON_TILE = 16; /* mask pixels per motion tile */

/* How much the picture moved in each mask tile since the last frame: the change of each tile's
 * mean luma, in levels. Averaging a tile cancels sensor noise; someone moving changes
 * the mean. The motion of the most-changed neighbour counts, so motion at a tile border is seen
 * on both sides. */
static std::vector<float> tile_motion(const uint8_t *bgra, int fw, int fh, int mw, int mh, std::vector<float> &prev)
{
	const int T = PERSON_TILE;
	int tw = (mw + T - 1) / T, th = (mh + T - 1) / T;
	std::vector<float> luma((size_t)tw * th, 0.0f);
	for (int ty = 0; ty < th; ty++)
		for (int tx = 0; tx < tw; tx++) {
			int x0 = tx * T * fw / mw, x1 = std::min(fw, (tx + 1) * T * fw / mw);
			int y0 = ty * T * fh / mh, y1 = std::min(fh, (ty + 1) * T * fh / mh);
			long sum = 0, n = 0;
			for (int y = y0; y < y1; y += 2)
				for (int x = x0; x < x1; x += 2, n++) {
					const uint8_t *px = bgra + ((size_t)y * fw + x) * 4;
					sum += px[0] * 29 + px[1] * 150 + px[2] * 77;
				}
			luma[(size_t)ty * tw + tx] = n ? (float)sum / (float)(n * 256) : 0.0f;
		}
	std::vector<float> motion((size_t)tw * th, 255.0f);
	if (prev.size() == luma.size()) {
		for (int ty = 0; ty < th; ty++)
			for (int tx = 0; tx < tw; tx++) {
				float m = 0.0f;
				for (int dy = -1; dy <= 1; dy++)
					for (int dx = -1; dx <= 1; dx++) {
						int x = tx + dx, y = ty + dy;
						if (x >= 0 && y >= 0 && x < tw && y < th) {
							size_t i = (size_t)y * tw + x;
							m = std::max(m, std::fabs(luma[i] - prev[i]));
						}
					}
				motion[(size_t)ty * tw + tx] = m; /* levels of mean luma change */
			}
	}
	prev.swap(luma);
	return motion;
}

/* Temporal smoothing of the person mask, graded by the picture's motion. Still areas blend
 * slowly, so the edge doesn't shimmer with sensor noise or the model's own wobble. Small, steady
 * motion (swaying, talking) is still smoothed: the guided filter puts the final edge on the
 * current frame's outline, so a mask that is a frame or two behind doesn't make the edge trail.
 * Large changes (a fast arm, stepping aside) take the new mask at once. */
static void smooth_person(std::vector<uint8_t> &mask, const std::vector<uint8_t> &next, int w, int h,
			  const std::vector<float> &motion, int stride = 1, int channel = 0)
{
	const int T = PERSON_TILE;
	int tw = (w + T - 1) / T;
	bool have = motion.size() == (size_t)tw * ((h + T - 1) / T);
	for (int y = 0; y < h; y++)
		for (int x = 0; x < w; x++) {
			size_t i = ((size_t)y * w + x) * stride + channel;
			float m = have ? motion[(size_t)(y / T) * tw + x / T] : 255.0f;
			float small = std::clamp((m - 1.5f) / 4.5f, 0.0f, 1.0f); /* noise .. steady motion */
			float large = std::clamp((m - 8.0f) / 16.0f, 0.0f, 1.0f); /* a big change */
			/* of 256: still ~1/9 of the new mask per frame, steady motion ~1/3, a big change all */
			int wgt = (int)(28.0f + small * 52.0f + large * 176.0f);
			int d = (int)next[i] - (int)mask[i];
			mask[i] = (uint8_t)std::clamp((int)mask[i] + ((d * wgt) >> 8), 0, 255);
		}
}

void face_tracker::run_segmentation()
{
	if (!models_dir.empty())
		guarded("loading the segmentation model",
			[this] { segmenter = std::make_unique<SkinSegmenter>(models_dir); });
	seg.busy = false;
	/* an analysis that threw stays off (logged once); the others go on */
	bool seg_off = false, person_off = false;
	for (;;) {
		std::unique_lock<std::mutex> lk(seg.m);
		seg.cv.wait(lk, [this] { return seg.has_job || seg.quit; });
		if (seg.quit)
			return;
		seg.has_job = false;
		lk.unlock();

		std::vector<uint8_t> m;
		int mw = 0, mh = 0;
		bool ok = false;
		if (segmenter && segmenter->ready() && !seg_off) {
			if (!guarded("skin segmentation",
				     [&] { ok = segmenter->run(seg.buf.data(), seg.w, seg.h, seg.w * 4, m, mw, mh); }))
				seg_off = true, ok = false;
		} else if (backend_ready && backend && !seg_off) { /* person-only fallback (Apple Vision) -> alpha */
			std::vector<uint8_t> p;
			if (!guarded("person segmentation",
				     [&] { ok = backend->segment(seg.buf.data(), seg.w, seg.h, seg.w * 4, p, mw, mh); }))
				seg_off = true, ok = false;
			if (ok) {
				m.assign(p.size() * 4, 0);
				for (size_t i = 0; i < p.size(); i++)
					m[i * 4 + 3] = p[i];
			}
		}
		if (ok && mw > 0 && mh > 0) {
			std::vector<float> mmotion = tile_motion(seg.buf.data(), seg.w, seg.h, mw, mh, mask_luma);
			std::lock_guard<std::mutex> g(mask_m);
			mask_raw = m;
			mask_raw_w = mw;
			mask_raw_h = mh;
			mask_raw_ts = seg.ts;
			mask_raw_serial++;
			mask_motion.swap(mmotion);
			bool blend = mask_w == (uint32_t)mw && mask_h == (uint32_t)mh && mask.size() == m.size();
			if (!blend) {
				mask = m;
				mask_w = mw;
				mask_h = mh;
			} else { /* against flicker, without trailing: small changes (noise) are averaged, real
				    * movement (a big change) is taken at once */
				for (size_t i = 0; i < mask.size(); i++) {
					if (i % 4 == 3)
						continue; /* the person: graded by the picture's motion, below */
					int d = (int)m[i] - (int)mask[i];
					mask[i] = (d > 40 || d < -40) ? m[i] : (uint8_t)((mask[i] + m[i] + 1) / 2);
				}
				smooth_person(mask, m, mw, mh, mask_motion, 4, 3);
			}
			mask_serial++;
#if !defined(__APPLE__)
			if (person_enabled.load()) {
				/* the person (alpha), against flicker without trailing, as the skin above (it
				 * follows someone moving a frame or two sooner than smooth_person's) */
				bool same = person_w == (uint32_t)mw && person_h == (uint32_t)mh;
				person.resize((size_t)mw * mh);
				for (size_t i = 0; i < person.size(); i++) {
					int next = m[i * 4 + 3], d = next - (int)person[i];
					person[i] = (!same || d > 40 || d < -40) ? (uint8_t)next
										 : (uint8_t)((person[i] + next + 1) / 2);
				}
				person_w = mw;
				person_h = mh;
				person_ts = seg.ts;
				person_serial++;
			}
#endif
		}
#if defined(__APPLE__)
		if (person_enabled.load() && !person_off) {
			std::vector<uint8_t> p;
			int pw = 0, ph = 0;
			bool got = false;
			if (!guarded("Vision person segmentation", [&] {
				    if (!person_vision)
					    person_vision = std::make_unique<PersonVision>();
				    person_vision->set_quality(person_quality.load());
				    got = person_vision->run(seg.buf.data(), seg.w, seg.h, seg.w * 4, p, pw, ph);
			    }))
				person_off = true, got = false;
			if (got) {
				person_motion = tile_motion(seg.buf.data(), seg.w, seg.h, pw, ph, person_luma);
				std::lock_guard<std::mutex> g(mask_m);
				if (person_w == (uint32_t)pw && person_h == (uint32_t)ph && person.size() == p.size()) {
					smooth_person(person, p, pw, ph, person_motion);
				} else {
					person.swap(p);
					person_w = pw;
					person_h = ph;
				}
				person_serial++;
				person_ts = seg.ts;
			}
		}
#endif
		/* pigment calibration from confident skin pixels of this frame */
		if (ok && (int)m.size() == mw * mh * 4 && now_ns() >= pigment_next_ns) {
			PigmentBasis b;
			if (pigment_calibrate(seg.buf.data(), seg.w, seg.h, seg.w * 4, m.data(), mw, mh, b)) {
				std::lock_guard<std::mutex> g(mask_m);
				if (pigment_calibrated)
					pigment_blend(pigment, b, 0.3f);
				else
					pigment = b;
				pigment_calibrated = true;
			}
			pigment_next_ns = now_ns() + 2000000000ULL;
		}
		seg.busy = false;
	}
}

/* ---------- C API ---------- */

extern "C" face_tracker_t *face_tracker_create(const char *models_dir)
{
	auto *t = new face_tracker();
	t->models_dir = models_dir ? models_dir : "";
#if defined(BEAUTY_TRACKER_VISION)
	t->backend = create_vision_backend(); /* cheap: no models to load */
#endif
	t->lm.busy = true; /* until the worker has loaded its models */
	t->seg.busy = true;
	/* whatever still escapes a worker ends only that worker: it stays busy, so its frames are
	 * dropped, and the app goes on */
	t->lm.thread = std::thread([t] { guarded("the face tracker", [t] { t->run_landmarks(); }); });
	t->seg.thread = std::thread([t] { guarded("the segmentation", [t] { t->run_segmentation(); }); });
	return t;
}

extern "C" void face_tracker_destroy(face_tracker_t *t)
{
	if (!t)
		return;
	for (Worker *w : {&t->lm, &t->seg}) {
		{
			std::lock_guard<std::mutex> g(w->m);
			w->quit = true;
		}
		w->cv.notify_all();
		if (w->thread.joinable())
			w->thread.join();
	}
	delete t;
}

extern "C" const char *face_tracker_backend_name(face_tracker_t *t)
{
	return t && t->backend_ready && t->backend ? t->backend->name() : "loading";
}

extern "C" bool face_tracker_busy(face_tracker_t *t)
{
	return t->lm.busy.load();
}

static bool queue_frame(Worker &w, const uint8_t *data, uint32_t linesize, uint32_t width, uint32_t height,
			uint64_t id, uint64_t ts)
{
	bool expected = false;
	if (!w.busy.compare_exchange_strong(expected, true))
		return false;
	{
		std::lock_guard<std::mutex> g(w.m);
		w.buf.resize((size_t)width * height * 4);
		for (uint32_t y = 0; y < height; y++)
			memcpy(w.buf.data() + (size_t)y * width * 4, data + (size_t)y * linesize, (size_t)width * 4);
		w.w = (int)width;
		w.h = (int)height;
		w.id = id;
		w.ts = ts;
		w.has_job = true;
	}
	w.cv.notify_one();
	return true;
}

extern "C" bool face_tracker_submit_bgra(face_tracker_t *t, const uint8_t *data, uint32_t linesize, uint32_t width,
					 uint32_t height, uint64_t frame_id, uint64_t timestamp_ns)
{
	/* segmentation on its own thread, never blocking landmarks: ~30 Hz while a light follows the
	 * body with it, ~15 Hz otherwise; edges are snapped to every frame on the GPU */
	/* every new frame while the background needs the person (Vision is fast on the Neural
	 * Engine; the worker drops frames while busy) */
	const uint64_t SEG_INTERVAL_NS = t->seg_every.load() ? 0ULL : t->seg_fast.load() ? 33000000ULL : 66000000ULL;
	if (t->seg_enabled.load() && timestamp_ns - t->seg_last_ns >= SEG_INTERVAL_NS &&
	    queue_frame(t->seg, data, linesize, width, height, frame_id, timestamp_ns))
		t->seg_last_ns = timestamp_ns;
	return queue_frame(t->lm, data, linesize, width, height, frame_id, timestamp_ns);
}

extern "C" bool face_tracker_wait(face_tracker_t *t, uint64_t frame_id, float timeout_ms)
{
	uint64_t t0 = now_ns();
	bool ok;
	{
		std::unique_lock<std::mutex> lk(t->res_m);
		ok = t->res_cv.wait_for(lk, std::chrono::microseconds((int64_t)(timeout_ms * 1000.0f)),
					[&] { return t->processed_id >= frame_id; });
	}
	/* LIGHTAIR_TRACKER_PROFILE=1: how long the render thread waits for each frame's landmarks */
	static const bool prof = getenv("LIGHTAIR_TRACKER_PROFILE") != nullptr;
	if (prof) {
		double ms = (double)(now_ns() - t0) / 1e6;
		t->wait_sum += ms;
		t->wait_max = std::max(t->wait_max, ms);
		t->wait_late += ok ? 0 : 1;
		if (++t->wait_n == 300) {
			tracker_log("render wait for landmarks: mean %.2f ms, max %.2f ms, %d of 300 frames hit the %.0f ms cap",
				    t->wait_sum / t->wait_n, t->wait_max, t->wait_late, timeout_ms);
			t->wait_sum = t->wait_max = 0;
			t->wait_n = t->wait_late = 0;
		}
	}
	return ok;
}

static void lerp_face(ft_face *out, const ft_face *a, const ft_face *b, float k)
{
	*out = *a;
	for (int i = 0; i < a->num_points; i++) {
		out->pts[i].x = a->pts[i].x + (b->pts[i].x - a->pts[i].x) * k;
		out->pts[i].y = a->pts[i].y + (b->pts[i].y - a->pts[i].y) * k;
	}
}

extern "C" bool face_tracker_get_at(face_tracker_t *t, uint64_t id, ft_face *out)
{
	std::lock_guard<std::mutex> g(t->res_m);
	memset(out, 0, sizeof(*out));
	const ft_face *lo = nullptr, *hi = nullptr, *lo2 = nullptr;
	for (int i = 0; i < t->hist_count; i++) {
		const ft_face *f = &t->hist[(t->hist_head + HISTORY - 1 - i) % HISTORY]; /* newest first */
		if (f->frame_id >= id)
			hi = f;
		if (f->frame_id <= id) {
			if (!lo)
				lo = f;
			else if (!lo2)
				lo2 = f;
		}
	}
	const uint64_t MAX_GAP = 12;
	if (lo && hi && lo != hi && lo->num_points == hi->num_points && hi->frame_id - lo->frame_id <= MAX_GAP) {
		lerp_face(out, lo, hi, (float)(id - lo->frame_id) / (float)(hi->frame_id - lo->frame_id));
	} else if (lo && !hi && lo2 && lo2->num_points == lo->num_points && lo->frame_id - lo2->frame_id <= MAX_GAP &&
		   id - lo->frame_id <= 3) {
		float k = 0.8f * (float)(id - lo->frame_id) / (float)(lo->frame_id - lo2->frame_id);
		lerp_face(out, lo, lo2, -k);
	} else if (lo) {
		*out = *lo;
	} else if (hi) {
		*out = *hi;
	}
	out->frame_id = id;
	out->present = out->valid && (now_ns() - t->last_seen_ns) < PRESENT_TIMEOUT_NS;
	return out->valid;
}

extern "C" void face_tracker_set_segmentation_fast(face_tracker_t *t, bool fast)
{
	t->seg_fast = fast;
}

extern "C" void face_tracker_set_segmentation(face_tracker_t *t, bool enabled)
{
	t->seg_enabled = enabled;
}

extern "C" uint8_t *face_tracker_take_mask(face_tracker_t *t, uint64_t *serial, uint32_t *w, uint32_t *h)
{
	std::lock_guard<std::mutex> g(t->mask_m);
	if (t->mask.empty() || t->mask_serial == *serial)
		return nullptr;
	auto *copy = (uint8_t *)malloc(t->mask.size());
	memcpy(copy, t->mask.data(), t->mask.size());
	*w = t->mask_w;
	*h = t->mask_h;
	*serial = t->mask_serial;
	return copy;
}

extern "C" void face_tracker_set_person(face_tracker_t *t, bool enabled, int quality)
{
	t->person_enabled = enabled;
	t->person_quality = quality; /* (macOS: the multiclass segmenter has one quality) */
}

extern "C" void face_tracker_set_segmentation_every_frame(face_tracker_t *t, bool every)
{
	t->seg_every = every;
}

extern "C" uint8_t *face_tracker_take_person(face_tracker_t *t, uint64_t *serial, uint32_t *w, uint32_t *h)
{
	std::lock_guard<std::mutex> g(t->mask_m);
	if (t->person.empty() || t->person_serial == *serial)
		return nullptr;
	auto *copy = (uint8_t *)malloc(t->person.size());
	memcpy(copy, t->person.data(), t->person.size());
	*w = t->person_w;
	*h = t->person_h;
	*serial = t->person_serial;
	return copy;
}

extern "C" bool face_tracker_get_raw(face_tracker_t *t, uint64_t *serial, ft_face *face, bool *found,
				    uint64_t *timestamp_ns, uint32_t *w, uint32_t *h)
{
	std::lock_guard<std::mutex> g(t->res_m);
	if (!t->raw_serial || t->raw_serial == *serial)
		return false;
	*serial = t->raw_serial;
	*found = t->raw_found;
	*timestamp_ns = t->raw_ts;
	*w = t->raw_w;
	*h = t->raw_h;
	if (t->raw_found)
		*face = t->raw;
	else
		memset(face, 0, sizeof(*face));
	return true;
}

extern "C" bool face_tracker_copy_mask(face_tracker_t *t, bool person, uint64_t *serial, uint8_t *out,
				      uint64_t capacity, uint32_t *w, uint32_t *h, uint64_t *timestamp_ns)
{
	std::lock_guard<std::mutex> g(t->mask_m);
	const std::vector<uint8_t> &m = person ? t->person : t->mask_raw;
	uint64_t s = person ? t->person_serial : t->mask_raw_serial;
	if (m.empty() || s == *serial)
		return false;
	*w = person ? t->person_w : t->mask_raw_w;
	*h = person ? t->person_h : t->mask_raw_h;
	*timestamp_ns = person ? t->person_ts : t->mask_raw_ts;
	if (!out || capacity < m.size())
		return false;
	memcpy(out, m.data(), m.size());
	*serial = s;
	return true;
}

extern "C" void face_tracker_stats(face_tracker_t *t, float *mean_ms, float *detect_ratio)
{
	std::lock_guard<std::mutex> g(t->res_m);
	*mean_ms = t->mean_ms;
	*detect_ratio = t->detect_ratio;
}

extern "C" bool face_tracker_get_pigment(face_tracker_t *t, ft_pigment *out)
{
	if (!t) {
		PigmentBasis b = pigment_prior_basis();
		std::copy(b.mel, b.mel + 3, out->mel);
		std::copy(b.hem, b.hem + 3, out->hem);
		std::copy(b.inv, b.inv + 9, out->inv);
		out->calibrated = false;
		return false;
	}
	std::lock_guard<std::mutex> g(t->mask_m);
	for (int i = 0; i < 3; i++) {
		out->mel[i] = t->pigment.mel[i];
		out->hem[i] = t->pigment.hem[i];
	}
	for (int i = 0; i < 9; i++)
		out->inv[i] = t->pigment.inv[i];
	out->calibrated = t->pigment_calibrated;
	return true;
}
